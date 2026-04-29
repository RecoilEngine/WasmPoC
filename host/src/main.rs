use anyhow::Result;
use customizable_buddy::{BuddyAllocator, LinkedListBuddy};
use flecs_ecs::prelude::*;
use flecs_ecs::sys::*;
use std::collections::HashMap;
use std::os::raw::c_void;
use std::ptr::NonNull;
use std::sync::Arc;
use std::sync::Mutex;
use wasmtime::{Config, Engine, LinearMemory, MemoryCreator, MemoryType, Store};

pub const MAX_COLUMNS: usize = 8;

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct ColumnDesc {
    pub offset: i32,
    pub size: u32,
}

#[repr(C, align(8))]
#[derive(Clone, Copy)]
pub struct IterDesc {
    pub count: u32,
    pub column_count: u32,
    pub delta_time: f32,
    pub result: i32,
    pub columns: [ColumnDesc; MAX_COLUMNS],
}

impl Default for IterDesc {
    fn default() -> Self {
        Self {
            count: 0,
            column_count: 0,
            delta_time: 0.0,
            result: 0,
            columns: [ColumnDesc::default(); MAX_COLUMNS],
        }
    }
}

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

const MIN_ORDER: usize = 4;
const MAX_ORDER: usize = 24;

struct ArenaState {
    buddy: BuddyAllocator<MAX_ORDER, LinkedListBuddy, LinkedListBuddy>,
    sizes: HashMap<usize, usize>,
}

static ARENA: std::sync::OnceLock<Mutex<ArenaState>> = std::sync::OnceLock::new();
static ARENA_BASE: std::sync::OnceLock<usize> = std::sync::OnceLock::new();

unsafe extern "C-unwind" fn flecs_malloc(size: ecs_size_t) -> *mut c_void {
    if size <= 0 {
        return std::ptr::null_mut();
    }
    let mut arena = ARENA.get().unwrap().lock().unwrap();
    match arena
        .buddy
        .allocate_layout(std::alloc::Layout::from_size_align(size as usize, 8).unwrap())
    {
        Ok((ptr, block_size)) => {
            let p = ptr.as_ptr() as *mut u8;
            arena.sizes.insert(p as usize, block_size);
            p as *mut c_void
        }
        Err(_) => std::ptr::null_mut(),
    }
}

unsafe extern "C-unwind" fn flecs_calloc(size: ecs_size_t) -> *mut c_void {
    let ptr = flecs_malloc(size);
    if !ptr.is_null() {
        std::ptr::write_bytes(ptr as *mut u8, 0, size as usize);
    }
    ptr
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
    let copy_len = std::cmp::min(old_size, size as usize);
    match arena
        .buddy
        .allocate_layout(std::alloc::Layout::from_size_align(size as usize, 8).unwrap())
    {
        Ok((new_ptr, block_size)) => {
            let new_p = new_ptr.as_ptr();
            std::ptr::copy_nonoverlapping(ptr as *const u8, new_p as *mut u8, copy_len);
            arena
                .buddy
                .deallocate(NonNull::new_unchecked(ptr as *mut u8), old_size);
            arena.sizes.insert(new_p as usize, block_size);
            new_p as *mut c_void
        }
        Err(_) => {
            arena.sizes.insert(ptr as usize, old_size);
            std::ptr::null_mut()
        }
    }
}

unsafe extern "C-unwind" fn flecs_free(ptr: *mut c_void) {
    if ptr.is_null() {
        return;
    }
    let mut arena = ARENA.get().unwrap().lock().unwrap();
    if let Some(old_size) = arena.sizes.remove(&(ptr as usize)) {
        arena
            .buddy
            .deallocate(NonNull::new_unchecked(ptr as *mut u8), old_size);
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
        Ok(Box::new(FixedBuffer {
            ptr: self.ptr,
            len: self.len,
        }))
    }
}

struct PendingSystem {
    query_str: String,
    callback_name: String,
}

struct ResolvedSystem {
    query: *mut ecs_query_t,
    callback_name: String,
    scratch_ptr: i32,
}
unsafe impl Send for ResolvedSystem {}
unsafe impl Sync for ResolvedSystem {}

pub struct HostData {
    pending: Vec<PendingSystem>,
}

fn make_linker(engine: &Engine) -> wasmtime::Linker<HostData> {
    let mut linker = wasmtime::Linker::new(engine);

    linker
        .func_wrap::<_, ()>("env", "abort", |_: i32, _: i32, _: i32, _: i32| {
            eprintln!("guest called abort");
            std::process::abort();
        })
        .unwrap();

    linker
        .func_wrap(
            "env",
            "host_register_system",
            |mut caller: wasmtime::Caller<HostData>,
             qp: i32,
             ql: i32,
             cp: i32,
             cl: i32| {
                let mem = caller
                    .get_export("memory")
                    .unwrap()
                    .into_memory()
                    .unwrap();
                let data = mem.data(&caller);
                let qs =
                    String::from_utf8_lossy(&data[qp as usize..(qp + ql) as usize]).into_owned();
                let cs =
                    String::from_utf8_lossy(&data[cp as usize..(cp + cl) as usize]).into_owned();
                caller.data_mut().pending.push(PendingSystem {
                    query_str: qs,
                    callback_name: cs,
                });
            },
        )
        .unwrap();

    linker
}

fn alloc_scratch_in_arena() -> i32 {
    let mut arena = ARENA.get().unwrap().lock().unwrap();
    let layout =
        std::alloc::Layout::from_size_align(std::mem::size_of::<IterDesc>(), 8).unwrap();
    let ptr = arena.buddy.allocate_layout(layout).unwrap().0;
    let base = *ARENA_BASE.get().unwrap();
    (ptr.as_ptr() as *const u8 as usize - base) as i32
}

fn build_component_map(world: &World) -> HashMap<String, ecs_entity_t> {
    let mut map = HashMap::new();
    map.insert(
        "Position".to_string(),
        <Position as flecs_ecs::core::ComponentId>::entity_id(world),
    );
    map.insert(
        "Velocity".to_string(),
        <Velocity as flecs_ecs::core::ComponentId>::entity_id(world),
    );
    map
}

fn resolve_systems(
    pending: Vec<PendingSystem>,
    world: &World,
    components: &HashMap<String, ecs_entity_t>,
) -> Vec<ResolvedSystem> {
    let world_ptr = (&world).world_ptr_mut();
    let mut out = Vec::new();
    for ps in pending {
        let query = unsafe {
            let mut desc: ecs_query_desc_t = std::mem::zeroed();
            for (i, name) in ps.query_str.split(',').enumerate() {
                let name = name.trim();
                let &id = components
                    .get(name)
                    .unwrap_or_else(|| panic!("unknown component: {}", name));
                desc.terms[i].id = id;
            }
            ecs_query_init(world_ptr, &desc)
        };
        assert!(
            !query.is_null(),
            "failed to compile query: {}",
            ps.query_str
        );
        let scratch_ptr = alloc_scratch_in_arena();
        out.push(ResolvedSystem {
            query,
            callback_name: ps.callback_name,
            scratch_ptr,
        });
    }
    out
}

unsafe fn run_systems(
    world: &World,
    systems: &[ResolvedSystem],
    store: &mut Store<HostData>,
    instance: &wasmtime::Instance,
    wasm_base: usize,
    dt: f32,
) -> Result<Vec<i32>> {
    let world_ptr = (&world).world_ptr();
    let mut results = Vec::with_capacity(systems.len());

    for sys in systems {
        let cb = instance.get_typed_func::<i32, ()>(&mut *store, &sys.callback_name)?;

        let mut it = ecs_query_iter(world_ptr, sys.query);
        let mut sys_result = 0i32;

        while ecs_query_next(&mut it) {
            let field_count = (it.field_count as usize).min(MAX_COLUMNS);
            let mut desc = IterDesc {
                count: it.count as u32,
                column_count: field_count as u32,
                delta_time: dt,
                result: 0,
                columns: [ColumnDesc::default(); MAX_COLUMNS],
            };

            for col in 0..field_count {
                let raw_ptr =
                    unsafe { ecs_field_w_size(&it as *const _, 0, col as i8) } as usize;
                if raw_ptr != 0 {
                    let elem_sz =
                        unsafe { ecs_field_size(&it as *const _, col as i8) } as u32;
                    desc.columns[col] = ColumnDesc {
                        offset: (raw_ptr - wasm_base) as i32,
                        size: elem_sz,
                    };
                }
            }

            let scratch_host = (wasm_base + sys.scratch_ptr as usize) as *mut IterDesc;
            scratch_host.write(desc);

            cb.call(&mut *store, sys.scratch_ptr)?;

            sys_result += (*scratch_host).result;
        }
        results.push(sys_result);
    }
    Ok(results)
}

fn main() -> Result<()> {
    const ARENA_SIZE: usize = 8 * 1024 * 1024;
    let mut backing: Vec<u8> = vec![0u8; ARENA_SIZE];
    let base_ptr = backing.as_mut_ptr();

    ARENA_BASE.set(base_ptr as usize).unwrap();

    let heap_ptr = NonNull::new(base_ptr).unwrap();

    let mut buddy: BuddyAllocator<MAX_ORDER, LinkedListBuddy, LinkedListBuddy> =
        BuddyAllocator::new();
    buddy.init(MIN_ORDER, heap_ptr);
    unsafe { buddy.transfer(heap_ptr, ARENA_SIZE) };

    match ARENA.set(Mutex::new(ArenaState {
        buddy,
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

    let mut config = Config::new();
    config.memory_init_cow(false);
    config.with_host_memory(Arc::new(FixedMemoryCreator {
        ptr: base_ptr,
        len: ARENA_SIZE,
    }));

    let engine = Engine::new(&config)?;
    let module =
        wasmtime::Module::from_file(&engine, "target/wasm32-unknown-unknown/release/guest.wasm")?;
    let mut store = Store::new(&engine, HostData { pending: vec![] });

    let linker = make_linker(&engine);
    let instance = linker.instantiate(&mut store, &module)?;

    let memory = instance
        .get_memory(&mut store, "memory")
        .expect("module exports a memory");
    eprintln!(
        "wasmtime Memory data_ptr={:p}, backing={:p}",
        memory.data_ptr(&store),
        base_ptr
    );

    if let Ok(f) = instance.get_typed_func::<(), ()>(&mut store, "init") {
        f.call(&mut store, ())?;
    }

    let pending = std::mem::take(&mut store.data_mut().pending);
    let components = build_component_map(&world);
    let systems = resolve_systems(pending, &world, &components);
    let wasm_base = base_ptr as usize;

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

    let dt = 0.016_f32;
    let entity_count = 5usize;

    for frame in 0..30 {
        let sys_results =
            unsafe { run_systems(&world, &systems, &mut store, &instance, wasm_base, dt)? };

        let above = sys_results[2] as usize;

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
