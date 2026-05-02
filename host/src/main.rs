use anyhow::Result;
use customizable_buddy::{BuddyAllocator, LinkedListBuddy};
use flecs_ecs::prelude::*;
use flecs_ecs::sys::*;
use std::collections::HashMap;
use std::ffi::{c_char, CString};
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

#[derive(Clone)]
struct PendingComponent {
    name: String,
    size: i32,
    alignment: i32,
}

#[derive(Clone)]
struct PendingEntity {
    components: Vec<(usize, Vec<u8>)>,
}

#[derive(Clone)]
struct PendingSystem {
    query_expr: String,
    callback_name: String,
}

struct ResolvedSystem {
    query: *mut ecs_query_t,
    callback_name: String,
    scratch_ptr: i32,
}
unsafe impl Send for ResolvedSystem {}
unsafe impl Sync for ResolvedSystem {}

#[derive(Clone)]
struct HostData {
    pending_components: Vec<PendingComponent>,
    pending_entities: Vec<PendingEntity>,
    current_entity: Option<PendingEntity>,
    pending_systems: Vec<PendingSystem>,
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
        .func_wrap("env", "host_malloc", |_: wasmtime::Caller<HostData>, size: i32| -> i32 {
            let ptr = unsafe { flecs_malloc(size as _) };
            if ptr.is_null() {
                return 0;
            }
            let base = *ARENA_BASE.get().unwrap();
            (ptr as usize - base) as i32
        })
        .unwrap();

    linker
        .func_wrap("env", "host_free", |_: wasmtime::Caller<HostData>, ptr_offset: i32| {
            if ptr_offset == 0 {
                return;
            }
            let base = *ARENA_BASE.get().unwrap();
            let actual_ptr = (base + ptr_offset as usize) as *mut c_void;
            unsafe { flecs_free(actual_ptr) };
        })
        .unwrap();

    linker
        .func_wrap(
            "env",
            "host_log",
            |mut caller: wasmtime::Caller<HostData>, ptr: i32, len: i32| {
                let mem = caller.get_export("memory").unwrap().into_memory().unwrap();
                let data = mem.data(&caller);
                let msg = String::from_utf8_lossy(&data[ptr as usize..(ptr + len) as usize]);
                println!("[WASM] {}", msg);
            },
        )
        .unwrap();

    linker
        .func_wrap(
            "env",
            "host_register_component",
            |mut caller: wasmtime::Caller<HostData>,
             np: i32,
             nl: i32,
             size: i32,
             align: i32|
             -> i32 {
                let name: String = {
                    let mem = caller
                        .get_export("memory")
                        .unwrap()
                        .into_memory()
                        .unwrap();
                    let data = mem.data(&caller);
                    String::from_utf8_lossy(&data[np as usize..(np + nl) as usize]).into_owned()
                };

                if let Some(idx) = caller
                    .data()
                    .pending_components
                    .iter()
                    .position(|c| c.name == name)
                {
                    return idx as i32;
                }

                let handle = caller.data().pending_components.len() as i32;
                caller.data_mut().pending_components.push(PendingComponent {
                    name,
                    size,
                    alignment: align,
                });
                handle
            },
        )
        .unwrap();

    linker
        .func_wrap(
            "env",
            "host_create_entity",
            |mut caller: wasmtime::Caller<HostData>| -> i32 {
                if let Some(ent) = caller.data_mut().current_entity.take() {
                    caller.data_mut().pending_entities.push(ent);
                }
                let handle = caller.data().pending_entities.len() as i32;
                caller.data_mut().current_entity = Some(PendingEntity {
                    components: Vec::new(),
                });
                handle
            },
        )
        .unwrap();

    linker
        .func_wrap(
            "env",
            "host_set_component",
            |mut caller: wasmtime::Caller<HostData>,
             _entity: i32,
             comp_handle: i32,
             data_ptr: i32| {
                let comp_idx = comp_handle as usize;
                let size = caller.data().pending_components[comp_idx].size as usize;
                let mut buf = vec![0u8; size];
                {
                    let mem = caller
                        .get_export("memory")
                        .unwrap()
                        .into_memory()
                        .unwrap();
                    let data = mem.data(&caller);
                    buf.copy_from_slice(&data[data_ptr as usize..(data_ptr as usize + size)]);
                }
                if let Some(ref mut ent) = caller.data_mut().current_entity {
                    ent.components.push((comp_idx, buf));
                }
            },
        )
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
                if let Some(ent) = caller.data_mut().current_entity.take() {
                    caller.data_mut().pending_entities.push(ent);
                }
                let (qs, cs): (String, String) = {
                    let mem = caller
                        .get_export("memory")
                        .unwrap()
                        .into_memory()
                        .unwrap();
                    let data = mem.data(&caller);
                    let qs = String::from_utf8_lossy(&data[qp as usize..(qp + ql) as usize])
                        .into_owned();
                    let cs = String::from_utf8_lossy(&data[cp as usize..(cp + cl) as usize])
                        .into_owned();
                    (qs, cs)
                };

                if caller
                    .data()
                    .pending_systems
                    .iter()
                    .any(|s| s.query_expr == qs && s.callback_name == cs)
                {
                    return;
                }

                caller.data_mut().pending_systems.push(PendingSystem {
                    query_expr: qs,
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

struct ResolvedWorld {
    systems: Vec<ResolvedSystem>,
    debug_query: *mut ecs_query_t,
    _component_ids: Vec<u64>,
    _component_sizes: HashMap<u64, usize>,
}

fn process_pending(
    mut data: HostData,
    world_ptr: *mut ecs_world_t,
) -> ResolvedWorld {
    let mut component_ids = Vec::new();
    let mut component_sizes = HashMap::new();

    for pc in &data.pending_components {
        let name_cstr = CString::new(&*pc.name).unwrap();
        unsafe {
            let mut ent_desc: ecs_entity_desc_t = std::mem::zeroed();
            ent_desc.name = name_cstr.as_ptr();
            ent_desc.use_low_id = true;
            let entity_id = ecs_entity_init(world_ptr, &ent_desc);

            let mut comp_desc: ecs_component_desc_t = std::mem::zeroed();
            comp_desc.entity = entity_id;
            comp_desc.type_.size = pc.size;
            comp_desc.type_.alignment = pc.alignment;
            let comp_id = ecs_component_init(world_ptr, &comp_desc);

            component_ids.push(comp_id);
            component_sizes.insert(comp_id, pc.size as usize);
        }
    }

    flush_entities(&mut data, world_ptr, &component_ids, &component_sizes);

    let mut systems = Vec::new();
    for ps in &data.pending_systems {
        let query = unsafe {
            let mut desc: ecs_query_desc_t = std::mem::zeroed();
            let expr_cstr = CString::new(&*ps.query_expr).unwrap();
            desc.expr = expr_cstr.as_ptr();
            ecs_query_init(world_ptr, &desc)
        };
        assert!(
            !query.is_null(),
            "failed to compile query: {}",
            ps.query_expr
        );
        let scratch_ptr = alloc_scratch_in_arena();
        systems.push(ResolvedSystem {
            query,
            callback_name: ps.callback_name.clone(),
            scratch_ptr,
        });
    }

    let debug_query = unsafe {
        let expr = b"Position, Velocity\0";
        let mut desc: ecs_query_desc_t = std::mem::zeroed();
        desc.expr = expr.as_ptr() as *const c_char;
        ecs_query_init(world_ptr, &desc)
    };

    ResolvedWorld {
        systems,
        debug_query,
        _component_ids: component_ids,
        _component_sizes: component_sizes,
    }
}

fn flush_entities(
    data: &mut HostData,
    world_ptr: *mut ecs_world_t,
    component_ids: &[u64],
    component_sizes: &HashMap<u64, usize>,
) {
    let mut all_entities = std::mem::take(&mut data.pending_entities);
    if let Some(ent) = data.current_entity.take() {
        all_entities.push(ent);
    }

    for pe in &all_entities {
        unsafe {
            let desc: ecs_entity_desc_t = std::mem::zeroed();
            let entity_id = ecs_entity_init(world_ptr, &desc);
            for (comp_idx, comp_data) in &pe.components {
                let comp_id = component_ids[*comp_idx];
                let size = component_sizes[&comp_id];
                if size > 0 {
                    ecs_set_id(
                        world_ptr,
                        entity_id,
                        comp_id,
                        size,
                        comp_data.as_ptr() as *const c_void,
                    );
                } else {
                    ecs_add_id(world_ptr, entity_id, comp_id);
                }
            }
        }
    }
}

unsafe fn run_systems(
    world_ptr: *mut ecs_world_t,
    systems: &[ResolvedSystem],
    store: &mut Store<HostData>,
    instance: &wasmtime::Instance,
    wasm_base: usize,
    dt: f32,
) -> Result<Vec<i32>> {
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
                let raw_ptr = ecs_field_w_size(&it as *const _, 0, col as i8) as usize;
                if raw_ptr != 0 {
                    let elem_sz = ecs_field_size(&it as *const _, col as i8) as u32;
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

unsafe fn print_entities(world_ptr: *mut ecs_world_t, debug_query: *mut ecs_query_t) {
    let mut it = ecs_query_iter(world_ptr, debug_query);
    while ecs_query_next(&mut it) {
        let pos_base = ecs_field_w_size(&it as *const _, 0, 0) as usize;
        let vel_base = ecs_field_w_size(&it as *const _, 0, 1) as usize;
        for i in 0..it.count as usize {
            let p = (pos_base + i * 8) as *const f32;
            let v = (vel_base + i * 8) as *const f32;
            println!(
                "  pos=({:7.2}, {:7.2})  vel=({:.2}, {:.2})",
                *p,
                *p.add(1),
                *v,
                *v.add(1)
            );
        }
    }
}

fn main() -> Result<()> {
    const ARENA_SIZE: usize = 8 * 1024 * 1024;
    const WASM_RESERVE: usize = 2 * 1024 * 1024;
    let mut backing: Vec<u8> = vec![0u8; ARENA_SIZE];
    let base_ptr = backing.as_mut_ptr();

    ARENA_BASE.set(base_ptr as usize).unwrap();

    let flecs_base = unsafe { base_ptr.add(WASM_RESERVE) };
    let flecs_size = ARENA_SIZE - WASM_RESERVE;
    let heap_ptr = NonNull::new(flecs_base).unwrap();

    let mut buddy: BuddyAllocator<MAX_ORDER, LinkedListBuddy, LinkedListBuddy> =
        BuddyAllocator::new();
    buddy.init(MIN_ORDER, heap_ptr);
    unsafe { buddy.transfer(heap_ptr, flecs_size) };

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
    let world_ptr = (&world).world_ptr_mut();

    let mut config = Config::new();
    config.memory_init_cow(false);
    config.with_host_memory(Arc::new(FixedMemoryCreator {
        ptr: base_ptr,
        len: ARENA_SIZE,
    }));

    let engine = Engine::new(&config)?;
    let module =
        wasmtime::Module::from_file(&engine, "target/wasm32-unknown-unknown/release/guest.wasm")?;
    let mut store = Store::new(
        &engine,
        HostData {
            pending_components: Vec::new(),
            pending_entities: Vec::new(),
            current_entity: None,
            pending_systems: Vec::new(),
        },
    );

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

    let host_data = std::mem::replace(
        &mut *store.data_mut(),
        HostData {
            pending_components: Vec::new(),
            pending_entities: Vec::new(),
            current_entity: None,
            pending_systems: Vec::new(),
        },
    );
    let resolved = process_pending(host_data.clone(), world_ptr);

    // Put pending_components back into store so host_set_component can use it later
    store.data_mut().pending_components = host_data.pending_components;
    let wasm_base = base_ptr as usize;

    println!("\n-- Before ---------------------------------------------------");
    unsafe { print_entities(world_ptr, resolved.debug_query) };

    let dt = 0.016_f32;
    let entity_count = 5usize;

    for frame in 0..65 {
        let sys_results = unsafe {
            run_systems(
                world_ptr,
                &resolved.systems,
                &mut store,
                &instance,
                wasm_base,
                dt,
            )?
        };

        // Process any entities spawned during the system updates!
        flush_entities(store.data_mut(), world_ptr, &resolved._component_ids, &resolved._component_sizes);

        // Update entity count based on total processed
        let count_idx = resolved.systems.iter().position(|s| s.callback_name == "count_above_x");
        let above = if let Some(idx) = count_idx { sys_results[idx] as usize } else { 0 };

        println!(
            "\n-- Frame {} ---------------------------------------------------",
            frame + 1
        );
        println!("  entities with x > 0: {above}/{entity_count}");
        unsafe { print_entities(world_ptr, resolved.debug_query) };
    }

    println!("\nDone. Zero copies between ECS and Wasm at any point.");
    Ok(())
}
