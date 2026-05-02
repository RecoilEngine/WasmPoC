import { Position, Velocity } from "./types";

@external("env", "host_register_component")
declare function host_register_component(
	name_ptr: usize,
	name_len: i32,
	size: i32,
	alignment: i32,
): i32;

@external("env", "host_create_entity")
declare function host_create_entity(): i32;

@external("env", "host_set_component")
declare function host_set_component(
	entity: i32,
	comp_id: i32,
	data_ptr: usize,
): void;

@external("env", "host_register_system")
declare function host_register_system(
	query_ptr: usize,
	query_len: i32,
	cb_ptr: usize,
	cb_len: i32,
): void;

@external("env", "host_log")
declare function host_log(ptr: usize, len: i32): void;

@external("env", "host_malloc")
declare function host_malloc(size: i32): usize;

@external("env", "host_free")
declare function host_free(ptr: usize): void;

const COLS_OFFSET: usize = 16;
const COL_STEP: usize = 8;

@inline
function getCount(iter: usize): u32 {
	return load<u32>(iter);
}

@inline
function getDeltaTime(iter: usize): f32 {
	return load<f32>(iter + 8);
}

@inline
function getColOffset(iter: usize, idx: i32): usize {
	return load<i32>(iter + COLS_OFFSET + <usize>idx * COL_STEP) as usize;
}

@inline
function setResult(iter: usize, val: i32): void {
	store<i32>(iter + 12, val);
}

class ScopedAllocator {
	private allocations: usize[] = [];

	writeAscii(str: string): usize {
	const ptr = host_malloc(str.length);
	for (let i: i32 = 0; i < str.length; i++) {
	  store<u8>(ptr + <usize>i, <u8>str.charCodeAt(i));
	}
	this.allocations.push(ptr);
	return ptr;
	}

	freeAll(): void {
	for (let i = 0; i < this.allocations.length; i++) {
	  host_free(this.allocations[i]);
	}
	// Clear array just in case
	this.allocations = [];
	}
}

function registerComponent(name: string, size: i32, alignment: i32): i32 {
	const scope = new ScopedAllocator();
	const p = scope.writeAscii(name);
	const res = host_register_component(p, name.length, size, alignment);
	scope.freeAll();
	return res;
}

function registerSystem(query: string, callback: string): void {
	const scope = new ScopedAllocator();
	const qp = scope.writeAscii(query);
	const cp = scope.writeAscii(callback);
	host_register_system(qp, query.length, cp, callback.length);
	scope.freeAll();
}

export function log(msg: string): void {
	const scope = new ScopedAllocator();
	const p = scope.writeAscii(msg);
	host_log(p, msg.length);
	scope.freeAll();
}

function spawn(posComp: i32, velComp: i32, px: f32, py: f32, vx: f32, vy: f32, tagEnemy: i32 = -1): void {
	const e = host_create_entity();

	if (tagEnemy !== -1) {
		host_set_component(e, tagEnemy, 0);
	}

	const scratch = host_malloc(8); // 8 bytes for 2 floats
	store<f32>(scratch, px);
	store<f32>(scratch + 4, py);
	host_set_component(e, posComp, scratch);

	store<f32>(scratch, vx);
	store<f32>(scratch + 4, vy);
	host_set_component(e, velComp, scratch);

	host_free(scratch);
}

var g_posComp: i32 = 0;
var g_velComp: i32 = 0;
var g_tagEnemy: i32 = 0;

export function init(): void {
	const pos1 = registerComponent("Position", 8, 4);
	const pos2 = registerComponent("Position", 8, 4);
	log("Double register Position handles: " + pos1.toString() + " and " + pos2.toString());

	g_posComp = pos1;
	g_velComp = registerComponent("Velocity", 8, 4);
	g_tagEnemy = registerComponent("Enemy", 0, 1); // Size 0 is a Tag in Flecs!

	spawn(g_posComp, g_velComp, 10.0, 5.0, 1.0, 0.5);
	spawn(g_posComp, g_velComp, -3.0, 20.0, -2.0, 480.0, g_tagEnemy); // Fast enemy moving up!
	spawn(g_posComp, g_velComp, 600.0, 0.0, 5.0, 0.0);
	spawn(g_posComp, g_velComp, 0.0, -10.0, 0.0, 3.0);
	spawn(g_posComp, g_velComp, 50.0, 50.0, 1.5, -1.5, g_tagEnemy); // Another enemy

	log("Wasm Init Complete! Spawning 5 entities, 2 are Enemies.");

	registerSystem("Position, Velocity", "apply_velocity");
	registerSystem("Position, Velocity", "apply_velocity"); // Double register!
	registerSystem("Position", "clamp_positions");
	registerSystem("Position", "count_above_x");
	registerSystem("Position, Enemy", "enemy_logic");
}

export function apply_velocity(iter_ptr: i32): void {
	const iter = <usize>iter_ptr;
	const count = getCount(iter);
	const dt = getDeltaTime(iter);
	const pos_base = getColOffset(iter, 0);
	const vel_base = getColOffset(iter, 1);

	for (let i: u32 = 0; i < count; i++) {
		const p = Position.at(pos_base, <i32>i);
		const v = Velocity.at(vel_base, <i32>i);
		p.x += v.x * dt;
		p.y += v.y * dt;
	}
}

export function clamp_positions(iter_ptr: i32): void {
	const iter = <usize>iter_ptr;
	const count = getCount(iter);
	const pos_base = getColOffset(iter, 0);
	const bounds: f32 = 500.0;

	for (let i: u32 = 0; i < count; i++) {
		const p = Position.at(pos_base, <i32>i);
		p.x = Mathf.min(Mathf.max(p.x, -bounds), bounds);
		p.y = Mathf.min(Mathf.max(p.y, -bounds), bounds);
	}
}

export function count_above_x(iter_ptr: i32): void {
	const iter = <usize>iter_ptr;
	const count = getCount(iter);
	const pos_base = getColOffset(iter, 0);
	let n: i32 = 0;

	for (let i: u32 = 0; i < count; i++) {
		const p = Position.at(pos_base, <i32>i);
		if (p.x > 0.0) n++;
	}
	setResult(iter, n);
}

export function enemy_logic(iter_ptr: i32): void {
	const iter = <usize>iter_ptr;
	const count = getCount(iter);
	const pos_base = getColOffset(iter, 0);

	for (let i: u32 = 0; i < count; i++) {
		const p = Position.at(pos_base, <i32>i);

		// If an enemy reaches the top bound
		if (p.y > 450.0) {
			log("Enemy reached the top! Wasm is spawning a particle entity...");

			// Spawn a new particle!
			spawn(g_posComp, g_velComp, p.x, p.y - 10.0, 0.0, -50.0);

			// Reset enemy so it doesn't spam
			p.y = 0.0;
		}
	}
}
