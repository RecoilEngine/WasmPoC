@unmanaged
export class Position {
  x: f32;
  y: f32;

  @inline
  static at(base: usize, index: i32): Position {
    return changetype<Position>(base + (<usize>index * offsetof<Position>()));
  }
}

@unmanaged
export class Velocity {
  x: f32;
  y: f32;

  @inline
  static at(base: usize, index: i32): Velocity {
    return changetype<Velocity>(base + (<usize>index * offsetof<Velocity>()));
  }
}
