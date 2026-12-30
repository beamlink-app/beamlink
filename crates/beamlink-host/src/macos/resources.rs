//! 이 프로세스의 CPU 시간·resident 메모리(`task_info(MACH_TASK_BASIC_INFO)` 자체 FFI)와
//! 활성 프로세서 수(`sysctlbyname("hw.activecpu")` — Foundation
//! `ProcessInfo.activeProcessorCount` 와 같은 값). 읽기 전용이라 시험에서도 부른다.

use crate::resources::{TaskUsage, TaskUsageReader};

/// `MACH_TASK_BASIC_INFO`.
const MACH_TASK_BASIC_INFO: u32 = 20;
/// `KERN_SUCCESS`.
const KERN_SUCCESS: i32 = 0;

#[repr(C)]
#[derive(Debug, Default, Clone, Copy)]
struct TimeValue {
    seconds: i32,
    microseconds: i32,
}

/// `struct mach_task_basic_info`(`#pragma pack(4)`, 48바이트).
#[repr(C, packed(4))]
#[derive(Debug, Default, Clone, Copy)]
struct MachTaskBasicInfo {
    virtual_size: u64,
    resident_size: u64,
    resident_size_max: u64,
    user_time: TimeValue,
    system_time: TimeValue,
    policy: i32,
    suspend_count: i32,
}

const INFO_COUNT: u32 = (size_of::<MachTaskBasicInfo>() / size_of::<i32>()) as u32;
const _: () = assert!(size_of::<MachTaskBasicInfo>() == 48);

unsafe extern "C" {
    static mach_task_self_: u32;
    fn task_info(task: u32, flavor: u32, info: *mut i32, count: *mut u32) -> i32;
}

fn micros(time: TimeValue) -> u64 {
    // Swift 는 UInt64(seconds)·UInt64(microseconds) 로 바꿨다(음수면 trap) — 음수는 0 으로 본다.
    u64::try_from(time.seconds).unwrap_or(0) * 1_000_000
        + u64::try_from(time.microseconds).unwrap_or(0)
}

/// [`TaskUsageReader`] 의 macOS 구현(이 프로세스).
#[derive(Debug, Default, Clone, Copy)]
pub struct MachTaskUsage;

impl TaskUsageReader for MachTaskUsage {
    fn read(&mut self) -> Option<TaskUsage> {
        let mut info = MachTaskBasicInfo::default();
        let mut count = INFO_COUNT;
        // SAFETY: 출력 버퍼는 count 개의 i32 크기이고 mach_task_self_ 는 이 프로세스의 포트다.
        let result = unsafe {
            task_info(
                mach_task_self_,
                MACH_TASK_BASIC_INFO,
                (&raw mut info).cast::<i32>(),
                &mut count,
            )
        };
        if result != KERN_SUCCESS {
            return None;
        }
        let user = info.user_time;
        let system = info.system_time;
        Some(TaskUsage {
            cpu_time_us: micros(user) + micros(system),
            resident_bytes: info.resident_size,
        })
    }
}

/// 활성 프로세서 수. 읽지 못하면 `std::thread::available_parallelism`, 그것도 없으면 1.
pub fn active_processor_count() -> usize {
    let mut value: i32 = 0;
    let mut size = size_of::<i32>();
    // SAFETY: 이름은 NUL 로 끝나고 출력 자리는 i32 크기다.
    let status = unsafe {
        libc::sysctlbyname(
            c"hw.activecpu".as_ptr(),
            (&raw mut value).cast(),
            &mut size,
            std::ptr::null_mut(),
            0,
        )
    };
    if status == 0 && value > 0 {
        value as usize
    } else {
        std::thread::available_parallelism().map_or(1, usize::from)
    }
}
