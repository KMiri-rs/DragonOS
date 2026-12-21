use crate::libs::rand::soft_rand;

/// The machine has no source of random numbers besides a virtio device.
pub fn rand() -> usize {
    soft_rand()
}
