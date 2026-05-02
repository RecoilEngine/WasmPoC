# Wasm-Flecs Interop PoC

This repository is a Proof of Concept demonstrating a high-performance integration between the **Flecs ECS** (running in a Rust host) and **AssemblyScript** (running in Wasmtime).

## Key Features

*   **Shared Memory Allocator**: The Wasm guest uses the host's internal `BuddyAllocator` for string and buffer allocations, ensuring zero-copy data transfer.
*   **Dynamic Component Registration**: Wasm can define new component types at runtime, which are then registered in the native Flecs world.
*   **Zero-Copy System Iteration**: Wasm systems iterate directly over Flecs memory buffers using raw pointers.
*   **Deferred Entity Spawning**: Wasm systems can safely spawn new entities during simulation loops using a deferred command buffer.
*   **Flecs Tags & Queries**: Supports zero-sized components (Tags) and complex query expressions (e.g., `"Position, Enemy"`).
*   **Wasm-to-Host Logging**: Integrated logging from AssemblyScript back to the native console.
*   **Reentrant Registration**: Host functions deduplicate component and system registrations.

## Prerequisites

To build and run this project, you need:

1.  **Rust**: [Install Rust](https://www.rust-lang.org/tools/install)
2.  **AssemblyScript Compiler (`asc`)**:
    ```bash
    npm install -g assemblyscript
    ```
3.  **Cargo**: Part of the Rust installation.

## Project Structure

*   `host/`: Rust application using `wasmtime` and `flecs_sys`.
*   `guest/`: AssemblyScript source code that defines the simulation logic.

## Build & Run

### 1. Compile the Wasm Guest
From the project root:
```bash
asc guest/main.ts -o target/wasm32-unknown-unknown/release/guest.wasm
```

### 2. Run the Host
Run the host in release mode for maximum performance and to avoid C-level assertions:
```bash
cargo run --release -p host
```

## How it Works

1.  **Initialization**: The Host loads the Wasm module and calls its `init()` function.
2.  **Registration**: Inside `init()`, the Guest calls `host_register_component` and `host_register_system` to set up the ECS world.
3.  **Simulation Loop**: The Host runs a fixed-timestep loop (65 frames in this demo).
4.  **System Execution**: Each frame, the Host identifies which Wasm functions correspond to registered systems and calls them, passing a pointer to the Flecs iterator.
5.  **Memory Access**: The Guest uses the iterator pointer to find the start of component arrays in its own linear memory space and performs direct reads/writes.
6.  **Command Flushing**: Any entities spawned by the Guest during the loop are queued and flushed by the Host at the end of the frame.
