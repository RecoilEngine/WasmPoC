use flecs_ecs::prelude::*;
use flecs_ecs::sys::*;
use libc;
use std::os::raw::c_void;
use std::sync::Arc;
use wasmtime::*;

struct HostBackedBuffer {
    ptr: *mut u8,
    len: usize,
}

unsafe impl Send for HostBackedBuffer {}
unsafe impl Sync for HostBackedBuffer {}

unsafe impl LinearMemory for HostBackedBuffer {
    fn byte_size(&self) -> usize {
        self.len
    }
    fn maximum_byte_size(&self) -> Option<usize> {
        Some(self.len)
    }
    fn grow_to(&mut self, new_size: usize) -> anyhow::Result<()> {
        if new_size > self.len {
            anyhow::bail!("host-backed memory is fixed size");
        }
        Ok(())
    }
    fn as_ptr(&self) -> *mut u8 {
        self.ptr
    }
    fn wasm_accessible(&self) -> std::ops::Range<usize> {
        0..self.len
    }
}

struct HostMemoryCreator {
    ptr: *mut u8,
    len: usize,
}
unsafe impl Send for HostMemoryCreator {}
unsafe impl Sync for HostMemoryCreator {}

unsafe impl MemoryCreator for HostMemoryCreator {
    fn new_memory(
        &self,
        _ty: MemoryType,
        _minimum: usize,
        _maximum: Option<usize>,
        _reserved: Option<usize>,
        _guard: usize,
    ) -> Result<Box<dyn LinearMemory>, String> {
        Ok(Box::new(HostBackedBuffer {
            ptr: self.ptr,
            len: self.len,
        }))
    }
}

unsafe extern "C-unwind" fn custom_malloc(size: ecs_size_t) -> *mut c_void {
    if size < 0 {
        return std::ptr::null_mut();
    }
    unsafe { libc::malloc(size as usize) as *mut c_void }
}

unsafe extern "C-unwind" fn custom_calloc(size: ecs_size_t) -> *mut c_void {
    if size < 0 {
        return std::ptr::null_mut();
    }
    unsafe { libc::calloc(1, size as usize) as *mut c_void }
}

unsafe extern "C-unwind" fn custom_realloc(ptr: *mut c_void, size: ecs_size_t) -> *mut c_void {
    if size < 0 {
        return std::ptr::null_mut();
    }
    unsafe { libc::realloc(ptr as *mut libc::c_void, size as usize) as *mut c_void }
}

unsafe extern "C-unwind" fn custom_free(ptr: *mut c_void) {
    if !ptr.is_null() {
        unsafe { libc::free(ptr as *mut libc::c_void) };
    }
}

#[derive(Component, Debug, Default)]
struct Position {
    x: f32,
    y: f32,
}

fn main() -> anyhow::Result<()> {
    println!("Setting up Flecs with custom allocators (modern flecs_ecs)...");

    unsafe {
        ecs_os_set_api_defaults();

        let mut os_api = ecs_os_get_api();

        os_api.malloc_ = Some(custom_malloc);
        os_api.calloc_ = Some(custom_calloc);
        os_api.realloc_ = Some(custom_realloc);
        os_api.free_ = Some(custom_free);

        ecs_os_set_api(&mut os_api);
    }

    println!("Initializing Flecs world...");

    let world = World::new();

    println!("Creating an entity and adding a component...");

    let entity = world.entity().set(Position { x: 10.0, y: 20.0 });

    println!("Created entity ID: {:?}", entity.id());

    entity.get::<&Position>(|pos| {
        println!(
            "Found Position component on entity x: {}, y: {}",
            pos.x, pos.y
        );
    });

    println!("Success! Flecs used custom allocators and modern flecs_ecs bindings.");

    // ── Simulate: external library gives us a pointer to its buffer ───────────
    let mut host_buffer: Vec<u8> = vec![10, 20, 30, 40, 50, 60, 70, 80];
    let ptr = host_buffer.as_mut_ptr();
    let len = host_buffer.len();

    // ── Configure Wasmtime to use our buffer as Wasm's linear memory ──────────
    let mut config = Config::new();
    config.with_host_memory(Arc::new(HostMemoryCreator { ptr, len }));
    let engine = Engine::new(&config)?;
    let _store = Store::new(&engine, ());

    // Load and instantiate your module here
    // let module = Module::from_file(&engine, "your_module.wasm")?;
    // let instance = Instance::new(&mut store, &module, &[])?;

    // Now you can call wasm functions that operate directly on host_buffer
    // let sum = instance.get_typed_func::<(i32, i32), i32>(&mut store, "sum")?;
    // println!("sum = {}", sum.call(&mut store, (0, 8))?);

    println!("host_buffer: {:?}", host_buffer);

    Ok(())
}
