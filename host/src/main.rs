use anyhow::Result;
use flecs_ecs::prelude::*;
use flecs_ecs::sys::*;
use std::collections::HashMap;
use std::os::raw::c_void;
use std::sync::Arc;
use std::sync::Mutex;
use wasmtime::{Config, Engine, LinearMemory, MemoryCreator, MemoryType, Store};

#[derive(Component, Debug, Default, Clone, Copy)]
#[repr(C)]
struct Position {
    x: f32,
    y: f32,
}

#[derive(Component, Debug, Default, Clone, Copy)]
#[repr(C)]
struct Velocity {
    x: f32,
    y: f32,
}

struct ArenaAllocator {
    base: *mut u8,
    size: usize,
}

unsafe impl Send for ArenaAllocator {}
unsafe impl Sync for ArenaAllocator {}

unsafe impl dlmalloc::Allocator for ArenaAllocator {
    fn alloc(&self, _size: usize) -> (*mut u8, usize, u32) {
        (self.base, self.size, 0)
    }
    fn remap(&self, _ptr: *mut u8, _old: usize, _new: usize, _can_move: bool) -> *mut u8 {
        std::ptr::null_mut()
    }
    fn free_part(&self, _ptr: *mut u8, _old: usize, _new: usize) -> bool {
        false
    }
    fn free(&self, _ptr: *mut u8, _size: usize) -> bool {
        false
    }
    fn can_release_part(&self, _flags: u32) -> bool {
        false
    }
    fn allocates_zeros(&self) -> bool {
        false
    }
    fn page_size(&self) -> usize {
        4096
    }
}

const ALIGN: usize = 8;

struct ArenaState {
    dl: dlmalloc::Dlmalloc<ArenaAllocator>,
    sizes: HashMap<usize, usize>,
}

static ARENA: std::sync::OnceLock<Mutex<ArenaState>> = std::sync::OnceLock::new();
static ARENA_BASE: std::sync::OnceLock<usize> = std::sync::OnceLock::new();

unsafe extern "C-unwind" fn flecs_malloc(size: ecs_size_t) -> *mut c_void {
    if size <= 0 {
        return std::ptr::null_mut();
    }
    let mut arena = ARENA.get().unwrap().lock().unwrap();
    let ptr = arena.dl.malloc(size as usize, ALIGN);
    if !ptr.is_null() {
        arena.sizes.insert(ptr as usize, size as usize);
    }
    ptr as *mut c_void
}

unsafe extern "C-unwind" fn flecs_calloc(size: ecs_size_t) -> *mut c_void {
    if size <= 0 {
        return std::ptr::null_mut();
    }
    let mut arena = ARENA.get().unwrap().lock().unwrap();
    let ptr = arena.dl.calloc(size as usize, ALIGN);
    if !ptr.is_null() {
        arena.sizes.insert(ptr as usize, size as usize);
    }
    ptr as *mut c_void
}

unsafe extern "C-unwind" fn flecs_realloc(ptr: *mut c_void, size: ecs_size_t) -> *mut c_void {
    if ptr.is_null() {
        return flecs_malloc(size);
    }
    if size <= 0 {
        flecs_free(ptr);
        return std::ptr::null_mut();
    }
    let mut arena = ARENA.get().unwrap().lock().unwrap();
    let old_size = arena.sizes.remove(&(ptr as usize)).unwrap_or(0);
    let new_ptr = arena
        .dl
        .realloc(ptr as *mut u8, old_size, ALIGN, size as usize);
    if !new_ptr.is_null() {
        arena.sizes.insert(new_ptr as usize, size as usize);
    }
    new_ptr as *mut c_void
}

unsafe extern "C-unwind" fn flecs_free(ptr: *mut c_void) {
    if ptr.is_null() {
        return;
    }
    let mut arena = ARENA.get().unwrap().lock().unwrap();
    if let Some(old_size) = arena.sizes.remove(&(ptr as usize)) {
        arena.dl.free(ptr as *mut u8, old_size, ALIGN);
    }
}

struct FixedBuffer {
    ptr: *mut u8,
    len: usize,
}
unsafe impl Send for FixedBuffer {}
unsafe impl Sync for FixedBuffer {}

unsafe impl LinearMemory for FixedBuffer {
    fn byte_size(&self) -> usize {
        self.len
    }
    fn byte_capacity(&self) -> usize {
        self.len
    }
    fn as_ptr(&self) -> *mut u8 {
        self.ptr
    }
    fn grow_to(&mut self, new: usize) -> Result<()> {
        anyhow::ensure!(new <= self.len, "arena is fixed size");
        Ok(())
    }
}

struct FixedMemoryCreator {
    ptr: *mut u8,
    len: usize,
}
unsafe impl Send for FixedMemoryCreator {}
unsafe impl Sync for FixedMemoryCreator {}

unsafe impl MemoryCreator for FixedMemoryCreator {
    fn new_memory(
        &self,
        _ty: MemoryType,
        _min: usize,
        _max: Option<usize>,
        _reserved: Option<usize>,
        _guard: usize,
    ) -> Result<Box<dyn LinearMemory>, String> {
        eprintln!(
            "FixedMemoryCreator::new_memory called, returning ptr={:p}",
            self.ptr
        );
        Ok(Box::new(FixedBuffer {
            ptr: self.ptr,
            len: self.len,
        }))
    }
}

fn wasm_offset<T>(ptr: *const T) -> i32 {
    let base = *ARENA_BASE.get().expect("arena base not set");
    let addr = ptr as usize;
    assert!(addr >= base, "pointer is not inside the arena");
    (addr - base) as i32
}

fn main() -> Result<()> {
    const ARENA_SIZE: usize = 8 * 1024 * 1024;
    let mut backing: Vec<u8> = vec![0u8; ARENA_SIZE];
    let base_ptr = backing.as_mut_ptr();

    ARENA_BASE.set(base_ptr as usize).unwrap();

    match ARENA.set(Mutex::new(ArenaState {
        dl: dlmalloc::Dlmalloc::new_with_allocator(ArenaAllocator {
            base: unsafe { base_ptr.add(2 * 1024 * 1024) },
            size: ARENA_SIZE - 2 * 1024 * 1024,
        }),
        sizes: HashMap::new(),
    })) {
        Ok(()) => {}
        Err(_) => panic!("failed to initialise arena"),
    }

    unsafe {
        ecs_os_set_api_defaults();
        let mut api = ecs_os_get_api();
        api.malloc_ = Some(flecs_malloc);
        api.calloc_ = Some(flecs_calloc);
        api.realloc_ = Some(flecs_realloc);
        api.free_ = Some(flecs_free);
        ecs_os_set_api(&mut api);
    }

    let world = World::new();

    world
        .entity()
        .set(Position { x: 10.0, y: 5.0 })
        .set(Velocity { x: 1.0, y: 0.5 });
    world
        .entity()
        .set(Position { x: -3.0, y: 20.0 })
        .set(Velocity { x: -2.0, y: 1.0 });
    world
        .entity()
        .set(Position { x: 600.0, y: 0.0 })
        .set(Velocity { x: 5.0, y: 0.0 });
    world
        .entity()
        .set(Position { x: 0.0, y: -10.0 })
        .set(Velocity { x: 0.0, y: 3.0 });
    world
        .entity()
        .set(Position { x: 50.0, y: 50.0 })
        .set(Velocity { x: 1.5, y: -1.5 });

    let mut pos_offset = 0i32;
    let mut vel_offset = 0i32;
    let mut entity_count = 0usize;

    let scratch_ptr: *mut i32 = unsafe {
        let mut arena = ARENA.get().unwrap().lock().unwrap();
        let ptr = arena.dl.malloc(4, ALIGN) as *mut i32;
        if !ptr.is_null() {
            arena.sizes.insert(ptr as usize, 4);
        }
        ptr
    };
    let scratch_offset = wasm_offset(scratch_ptr as *const i32);

    world
        .query::<(&Position, &Velocity)>()
        .build()
        .each_iter(|it, i, (pos, vel)| {
            if usize::from(i) == 0 {
                pos_offset = wasm_offset(pos as *const Position);
                vel_offset = wasm_offset(vel as *const Velocity);
                entity_count = it.count();
            }
        });

    println!("Position column -> wasm offset {pos_offset:#x}");
    println!("Velocity column -> wasm offset {vel_offset:#x}");
    println!("Scratch         -> wasm offset {scratch_offset:#x}");
    println!("Entity count    : {entity_count}");



    let mut config = Config::new();
    config.memory_init_cow(false);
    config.with_host_memory(Arc::new(FixedMemoryCreator {
        ptr: base_ptr,
        len: ARENA_SIZE,
    }));

    let engine = Engine::new(&config)?;
    let module =
        wasmtime::Module::from_file(&engine, "target/wasm32-unknown-unknown/release/guest.wasm")?;
    let mut store = Store::new(&engine, ());

    let linker = wasmtime::Linker::new(&engine);
    let instance = linker.instantiate(&mut store, &module)?;
    let memory = instance
        .get_memory(&mut store, "memory")
        .expect("module exports a memory");
    eprintln!(
        "wasmtime Memory data_ptr={:p}, backing={:p}",
        memory.data_ptr(&store),
        base_ptr
    );

    let dt = 0.016_f32;

    println!("\n-- Before ---------------------------------------------------");
    world
        .query::<(&Position, &Velocity)>()
        .build()
        .each(|(p, v)| {
            println!(
                "  pos=({:7.2}, {:7.2})  vel=({:.2}, {:.2})",
                p.x, p.y, v.x, v.y
            );
        });

    for frame in 0..3 {
        instance
            .get_typed_func::<(i32, i32, i32, f32), ()>(&mut store, "apply_velocity")?
            .call(
                &mut store,
                (pos_offset, vel_offset, entity_count as i32, dt),
            )?;

        instance
            .get_typed_func::<(i32, i32, f32), ()>(&mut store, "clamp_positions")?
            .call(&mut store, (pos_offset, entity_count as i32, 500.0))?;

        instance
            .get_typed_func::<(i32, i32, f32, i32), ()>(&mut store, "count_above_x")?
            .call(
                &mut store,
                (pos_offset, entity_count as i32, 0.0, scratch_offset),
            )?;

        let above = unsafe { scratch_ptr.read() };

        println!(
            "\n-- Frame {} ---------------------------------------------------",
            frame + 1
        );
        println!("  entities with x > 0: {above}/{entity_count}");
        world
            .query::<(&Position, &Velocity)>()
            .build()
            .each(|(p, v)| {
                println!(
                    "  pos=({:7.2}, {:7.2})  vel=({:.2}, {:.2})",
                    p.x, p.y, v.x, v.y
                );
            });
    }

    println!("\nDone. Zero copies between ECS and Wasm at any point.");
    Ok(())
}
