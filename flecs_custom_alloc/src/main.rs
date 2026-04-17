use flecs_ecs::prelude::*;
use flecs_ecs::sys::*;
use std::os::raw::c_void;
use libc;

// Custom allocation functions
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

// In modern flecs_ecs, we use the Component derive macro
#[derive(Component, Debug, Default)]
struct Position {
    x: f32,
    y: f32,
}

fn main() {
    println!("Setting up Flecs with custom allocators (modern flecs_ecs)...");

    unsafe {
        // Initialize OS API with defaults first
        ecs_os_set_api_defaults();
        
        // Get current API
        let mut os_api = ecs_os_get_api();

        // Override memory functions
        os_api.malloc_ = Some(custom_malloc);
        os_api.calloc_ = Some(custom_calloc);
        os_api.realloc_ = Some(custom_realloc);
        os_api.free_ = Some(custom_free);

        // Set the modified API
        ecs_os_set_api(&mut os_api);
    }

    println!("Initializing Flecs world...");
    
    // Create the world using flecs_ecs
    let world = World::new();

    println!("Creating an entity and adding a component...");
    
    // Use the modern API to create an entity and set a component
    let entity = world.entity()
        .set(Position { x: 10.0, y: 20.0 });

    println!("Created entity ID: {:?}", entity.id());
    
    // Efficiently get the component
    entity.get::<&Position>(|pos| {
        println!("Found Position component on entity x: {}, y: {}", pos.x, pos.y);
    });

    println!("Success! Flecs used custom allocators and modern flecs_ecs bindings.");
}
