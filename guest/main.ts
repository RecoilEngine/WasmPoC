import { Position, Velocity } from "./types";


export function apply_velocity(pos_offset: i32, vel_offset: i32, count: i32, dt: f32): void {
  for (let i = 0; i < count; i++) {
    let p = Position.at(pos_offset, i);
    let v = Velocity.at(vel_offset, i);
    p.x += v.x * dt;
    p.y += v.y * dt;
  }
}

export function clamp_positions(pos_offset: i32, count: i32, bounds: f32): void {
  for (let i = 0; i < count; i++) {
    let p = Position.at(pos_offset, i);
    p.x = Mathf.min(Mathf.max(p.x, -bounds), bounds);
    p.y = Mathf.min(Mathf.max(p.y, -bounds), bounds);
  }
}

export function count_above_x(pos_offset: i32, count: i32, threshold: f32): i32 {
  let n = 0;
  for (let i = 0; i < count; i++) {
    let p = Position.at(pos_offset, i);
    if (p.x > threshold) {
      n++;
    }
  }
  return n;
}
