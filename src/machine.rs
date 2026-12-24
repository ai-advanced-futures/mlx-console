//! What the Mac measures: memory, GPU work, and temperature.

use crate::proto::Machine;
use macmon::Sampler;
use std::ffi::{c_char, c_void};
use std::mem;
use std::thread::park_timeout;
use std::time::Duration;

/// The pause between two looks. A look has a cost, because the temperature sensors are slow.
const PAUSE: Duration = Duration::from_secs(2);
/// The pause while nobody wants to know.
const LONG_PAUSE: Duration = Duration::from_secs(60);

/// Calls `report` after each look at the Mac, also with the memory that all programs use.
/// To get a look at once, unpark this thread.
pub fn watch(is_wanted: impl Fn() -> bool, report: impl Fn(Machine, u64)) {
    let mut sampler = Sampler::new().ok();
    let chip = sampler.as_ref().map(|sampler| sampler.get_soc_info().chip_name.replace("Apple ", ""));
    let chip = chip.unwrap_or_default();
    let limit = gpu_limit();
    let mut is_first = true;
    loop {
        if let Some(now) = sampler.as_mut().and_then(|sampler| sampler.get_metrics_now().ok()) {
            let machine = Machine {
                chip: chip.clone(),
                memory: now.memory.ram_total,
                limit,
                // The work of the GPU is an average since the last look. At the start there is none.
                gpu: if is_first { 0.0 } else { now.gpu_scaled_ratio },
                heat: now.temp.gpu_temp_avg,
                ..Machine::default()
            };
            report(machine, now.memory.ram_usage);
        }
        is_first = false;
        park_timeout(if is_wanted() { PAUSE } else { LONG_PAUSE });
    }
}

/// The memory that all models together can use. Metal decides it for each Mac.
fn gpu_limit() -> u64 {
    #[link(name = "Metal", kind = "framework")]
    unsafe extern "C" {
        fn MTLCreateSystemDefaultDevice() -> *mut c_void;
    }
    // A program without windows gets no Metal device if this one is missing.
    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {}
    #[link(name = "objc")]
    unsafe extern "C" {
        fn sel_registerName(name: *const c_char) -> *const c_void;
        fn objc_msgSend();
    }
    // SAFETY: `recommendedMaxWorkingSetSize` takes no parameters and gives a 64-bit number.
    unsafe {
        let device = MTLCreateSystemDefaultDevice();
        if device.is_null() {
            return u64::MAX;
        }
        let ask: unsafe extern "C" fn(*mut c_void, *const c_void) -> u64 = mem::transmute(objc_msgSend as *const ());
        ask(device, sel_registerName(c"recommendedMaxWorkingSetSize".as_ptr()))
    }
}

/// The processes of a process group.
pub fn group(group: i32) -> Vec<i32> {
    let mut pids = vec![0i32; 64];
    let room = mem::size_of_val(&pids[..]) as i32;
    // SAFETY: the call writes at most `room` bytes to `pids`.
    let count = unsafe { libc::proc_listpgrppids(group, pids.as_mut_ptr().cast(), room) };
    pids.truncate(count.max(0) as usize);
    pids
}

/// The memory of all programs in a process group. This includes the GPU memory of a model.
pub fn group_memory(id: i32) -> u64 {
    group(id).into_iter().map(memory).sum()
}

fn memory(pid: i32) -> u64 {
    // SAFETY: all zeros is a correct value for this struct of numbers.
    let mut usage: libc::rusage_info_v4 = unsafe { mem::zeroed() };
    // SAFETY: `usage` is a struct of the version that the second parameter names.
    let result = unsafe { libc::proc_pid_rusage(pid, libc::RUSAGE_INFO_V4, (&raw mut usage).cast()) };
    if result == 0 { usage.ri_phys_footprint } else { 0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn metal_gives_the_limit() {
        let limit = gpu_limit();
        assert!(limit > 4_000_000_000 && limit < u64::MAX, "{limit}");
    }

    #[test]
    fn a_process_group_uses_memory() {
        // SAFETY: this call reads a number and cannot fail.
        let own = unsafe { libc::getpgrp() };
        assert!(group_memory(own) > 1_000_000);
        assert_eq!(group_memory(999_999), 0);
    }
}
