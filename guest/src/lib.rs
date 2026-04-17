#[no_mangle]
pub unsafe extern "C" fn apply_velocity(pos_offset: i32, vel_offset: i32, count: i32, dt: f32) {
    let pos = pos_offset as usize as *mut [f32; 2];
    let vel = vel_offset as usize as *const [f32; 2];
    for i in 0..count as isize {
        let p = &mut *pos.offset(i);
        let v = &*vel.offset(i);
        p[0] += v[0] * dt;
        p[1] += v[1] * dt;
    }
}

#[no_mangle]
pub unsafe extern "C" fn clamp_positions(pos_offset: i32, count: i32, bounds: f32) {
    let pos = pos_offset as usize as *mut [f32; 2];
    for i in 0..count as isize {
        let p = &mut *pos.offset(i);
        p[0] = p[0].clamp(-bounds, bounds);
        p[1] = p[1].clamp(-bounds, bounds);
    }
}

#[no_mangle]
pub unsafe extern "C" fn count_above_x(
    pos_offset: i32,
    count: i32,
    threshold: f32,
    result_offset: i32,
) {
    let pos = pos_offset as usize as *const [f32; 2];
    let mut n = 0i32;
    for i in 0..count as isize {
        if (*pos.offset(i))[0] > threshold {
            n += 1;
        }
    }
    *(result_offset as usize as *mut i32) = n;
}
