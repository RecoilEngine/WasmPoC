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

const STR_BASE: usize = 0x100000;
const DATA_SCRATCH: usize = 0x101000;
var strNext: usize = 0;

function writeAscii(str: string): usize {
  const ptr = STR_BASE + strNext;
  for (let i: i32 = 0; i < str.length; i++) {
    store<u8>(ptr + <usize>i, <u8>str.charCodeAt(i));
  }
  strNext += <usize>str.length;
  return ptr;
}

function registerComponent(name: string, size: i32, alignment: i32): i32 {
  const p = writeAscii(name);
  return host_register_component(p, name.length, size, alignment);
}

function registerSystem(query: string, callback: string): void {
  const qp = writeAscii(query);
  const ql = query.length;
  const cp = writeAscii(callback);
  const cl = callback.length;
  host_register_system(qp, ql, cp, cl);
}

function spawn(posComp: i32, velComp: i32, px: f32, py: f32, vx: f32, vy: f32): void {
  const e = host_create_entity();
  store<f32>(DATA_SCRATCH, px);
  store<f32>(DATA_SCRATCH + 4, py);
  host_set_component(e, posComp, DATA_SCRATCH);
  store<f32>(DATA_SCRATCH, vx);
  store<f32>(DATA_SCRATCH + 4, vy);
  host_set_component(e, velComp, DATA_SCRATCH);
}

export function init(): void {
  const posComp = registerComponent("Position", 8, 4);
  const velComp = registerComponent("Velocity", 8, 4);

  spawn(posComp, velComp, 10.0, 5.0, 1.0, 0.5);
  spawn(posComp, velComp, -3.0, 20.0, -2.0, 1.0);
  spawn(posComp, velComp, 600.0, 0.0, 5.0, 0.0);
  spawn(posComp, velComp, 0.0, -10.0, 0.0, 3.0);
  spawn(posComp, velComp, 50.0, 50.0, 1.5, -1.5);

  registerSystem("Position, Velocity", "apply_velocity");
  registerSystem("Position", "clamp_positions");
  registerSystem("Position", "count_above_x");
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
