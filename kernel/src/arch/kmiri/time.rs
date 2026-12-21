//! Time: the machine's clock counts nanoseconds, the same on every CPU, and
//! each CPU has one timer.
use alloc::sync::{Arc, Weak};
use core::sync::atomic::{AtomicU64, Ordering};

use system_error::SystemError;

use super::primitives::{current_cpu, time_now, timer_set};
use crate::{
    libs::spinlock::SpinLock,
    mm::percpu::PerCpu,
    time::{
        clocksource::{
            Clocksource, ClocksourceData, ClocksourceFlags, ClocksourceMask, ClocksourceUpdate,
            CycleNum, HZ,
        },
        jiffies::NSEC_PER_JIFFY,
        TimeArch,
    },
};

/// 这个是系统jiffies时钟源的固有频率（不是调频之后的）
pub const CLOCK_TICK_RATE: u32 = HZ as u32 * 1000000;

/// The clock in kHz.
pub(super) const CLOCK_KHZ: u64 = 1_000_000;

pub fn time_init() {}

pub struct KmiriTimeArch;

impl TimeArch for KmiriTimeArch {
    #[inline(always)]
    fn get_cycles() -> usize {
        time_now() as usize
    }

    fn cal_expire_cycles(ns: usize) -> usize {
        Self::get_cycles().wrapping_add(ns)
    }

    #[inline(always)]
    fn cycles2ns(cycles: usize) -> usize {
        cycles
    }
}

/// For each CPU, the end of the current period while its timer is periodic.
static PERIOD_END: [AtomicU64; PerCpu::MAX_CPU_NUM as usize] =
    [const { AtomicU64::new(0) }; PerCpu::MAX_CPU_NUM as usize];

/// This CPU's timer interrupts once every tick. `time/deadline.rs` calls this
/// again in every timer interrupt, which sets the timer for the next one.
pub(super) fn timer_periodic() {
    let now = time_now();
    let period_end = &PERIOD_END[current_cpu()];
    if period_end.load(Ordering::Relaxed) <= now {
        period_end.store(now + u64::from(NSEC_PER_JIFFY), Ordering::Relaxed);
    }
    timer_set(period_end.load(Ordering::Relaxed));
}

/// This CPU's timer interrupts once, in `delta_ns`.
pub(super) fn timer_oneshot(delta_ns: u64) {
    PERIOD_END[current_cpu()].store(0, Ordering::Relaxed);
    // The last value turns the timer off.
    timer_set(time_now().saturating_add(delta_ns).min(u64::MAX - 1));
}

/// The clock as a clocksource.
#[derive(Debug)]
struct KmiriClocksource(SpinLock<InnerKmiriClocksource>);

#[derive(Debug)]
struct InnerKmiriClocksource {
    data: ClocksourceData,
    self_ref: Weak<KmiriClocksource>,
}

impl Clocksource for KmiriClocksource {
    fn read(&self) -> CycleNum {
        CycleNum::new(time_now())
    }

    fn clocksource_data(&self) -> ClocksourceData {
        self.0.lock_irqsave().data.clone()
    }

    fn clocksource(&self) -> Arc<dyn Clocksource> {
        self.0.lock_irqsave().self_ref.upgrade().unwrap()
    }

    fn update_clocksource_data(&self, update: ClocksourceUpdate) -> Result<(), SystemError> {
        update.apply(&mut self.0.lock_irqsave().data);
        Ok(())
    }
}

pub(super) fn clocksource_init() -> Result<(), SystemError> {
    let data = ClocksourceData {
        name: "kmiri".into(),
        rating: 300,
        mask: ClocksourceMask::new(u64::MAX),
        mult: 0,
        shift: 0,
        max_cycles: Default::default(),
        max_idle_ns: Default::default(),
        flags: ClocksourceFlags::CLOCK_SOURCE_IS_CONTINUOUS,
        watchdog_last: CycleNum::new(0),
        cs_last: CycleNum::new(0),
        uncertainty_margin: 0,
        maxadj: 0,
    };
    let clocksource = Arc::new_cyclic(|self_ref| {
        KmiriClocksource(SpinLock::new(InnerKmiriClocksource {
            data,
            self_ref: self_ref.clone(),
        }))
    });
    // The list of clocksources keeps it.
    (clocksource as Arc<dyn Clocksource>).register(1000, CLOCK_KHZ as u32)
}
