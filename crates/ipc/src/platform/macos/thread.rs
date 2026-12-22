//! How soon a thread runs once it has something to do.

use mach2::kern_return::KERN_SUCCESS;
use mach2::mach_time::{mach_timebase_info, mach_timebase_info_data_t};
use mach2::thread_policy::{
    THREAD_TIME_CONSTRAINT_POLICY, THREAD_TIME_CONSTRAINT_POLICY_COUNT, thread_policy_set,
    thread_time_constraint_policy_data_t,
};

/// The calling thread runs at once when it is to, before every thread that
/// isn't one of these: it is said to need 1 ms in every 10, within 3 of being
/// woken. Whether the system lets it.
pub(crate) fn raise_for_audio() -> bool {
    let mut timebase = mach_timebase_info_data_t { numer: 0, denom: 0 };
    // SAFETY: it writes the local it is given, which lives until it returns.
    if unsafe { mach_timebase_info(&mut timebase) } != KERN_SUCCESS {
        return false;
    }
    // In the units of the machine's clock, `numer / denom` ns each.
    let units = |ms: u64| {
        let units = ms
            .saturating_mul(1_000_000)
            .saturating_mul(timebase.denom.into())
            .checked_div(timebase.numer.into())?;
        u32::try_from(units).ok()
    };
    let (Some(period), Some(computation), Some(constraint)) = (units(10), units(1), units(3))
    else {
        return false;
    };
    let mut policy = thread_time_constraint_policy_data_t {
        period,
        computation,
        constraint,
        preemptible: 1,
    };
    // SAFETY: the port is the calling thread's, which lives as long as the
    // call, and is the thread's own to keep (nothing is to be let go of). The
    // call reads the local `policy`, as long as the count says it is: the
    // count is that of the policy it is said to be.
    let set = unsafe {
        thread_policy_set(
            libc::pthread_mach_thread_np(libc::pthread_self()),
            THREAD_TIME_CONSTRAINT_POLICY,
            std::ptr::from_mut(&mut policy).cast(),
            THREAD_TIME_CONSTRAINT_POLICY_COUNT,
        )
    };
    set == KERN_SUCCESS
}
