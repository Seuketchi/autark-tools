//! Asking the card through NVML, NVIDIA's own library. It is loaded only when there is a card to ask, so a computer
//! without the driver needs none. The declarations follow `nvml.h`.

use std::collections::HashMap;
use std::ffi::{CString, c_char, c_int, c_uint, c_ulonglong, c_void};

use autark_common::stats::CardUse;

use crate::card::{Asked, Driver};

type Device = *mut c_void;

const SUCCESS: c_int = 0;
const NOT_FOUND: c_int = 6;
const INSUFFICIENT_SIZE: c_int = 7;
/// What a list's memory figure says when the driver does not know it.
const NOT_AVAILABLE: c_ulonglong = c_ulonglong::MAX;

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Utilization {
    gpu: c_uint,
    memory: c_uint,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Memory {
    total: c_ulonglong,
    free: c_ulonglong,
    used: c_ulonglong,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct ProcessInfo {
    pid: c_uint,
    used_memory: c_ulonglong,
    gpu_instance: c_uint,
    compute_instance: c_uint,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Sample {
    pid: c_uint,
    /// Microseconds.
    time: c_ulonglong,
    sm: c_uint,
    memory: c_uint,
    encoder: c_uint,
    decoder: c_uint,
}

type List = unsafe extern "C" fn(Device, *mut c_uint, *mut ProcessInfo) -> c_int;

struct Library {
    init: unsafe extern "C" fn() -> c_int,
    shutdown: unsafe extern "C" fn() -> c_int,
    handle: unsafe extern "C" fn(*const c_char, *mut Device) -> c_int,
    utilization: unsafe extern "C" fn(Device, *mut Utilization) -> c_int,
    memory: unsafe extern "C" fn(Device, *mut Memory) -> c_int,
    power: unsafe extern "C" fn(Device, *mut c_uint) -> c_int,
    graphics: List,
    compute: List,
    samples: unsafe extern "C" fn(Device, *mut Sample, *mut c_uint, c_ulonglong) -> c_int,
    /// Keeps the functions above loaded.
    _loaded: libloading::Library,
}

impl Library {
    fn load() -> Result<Self, libloading::Error> {
        // SAFETY: loading NVML runs nothing but its own set-up, and each name below is declared as `nvml.h` has it.
        unsafe {
            let loaded = libloading::Library::new("libnvidia-ml.so.1")?;
            Ok(Self {
                init: *loaded.get(b"nvmlInit_v2\0")?,
                shutdown: *loaded.get(b"nvmlShutdown\0")?,
                handle: *loaded.get(b"nvmlDeviceGetHandleByPciBusId_v2\0")?,
                utilization: *loaded.get(b"nvmlDeviceGetUtilizationRates\0")?,
                memory: *loaded.get(b"nvmlDeviceGetMemoryInfo\0")?,
                power: *loaded.get(b"nvmlDeviceGetPowerUsage\0")?,
                graphics: *loaded.get(b"nvmlDeviceGetGraphicsRunningProcesses_v3\0")?,
                compute: *loaded.get(b"nvmlDeviceGetComputeRunningProcesses_v3\0")?,
                samples: *loaded.get(b"nvmlDeviceGetProcessUtilization\0")?,
                _loaded: loaded,
            })
        }
    }
}

#[derive(Default)]
pub struct Nvml {
    library: Option<Library>,
    /// Set between `nvmlInit` and `nvmlShutdown`.
    device: Option<Device>,
    /// The time of the newest sample seen.
    since: c_ulonglong,
    /// Whether it has been said that the card can't be asked, which is tried again and again.
    told: bool,
}

// SAFETY: a device handle is a pointer into NVML, which may be called from any thread, and `Nvml` is used by one at a
// time.
unsafe impl Send for Nvml {}

impl Nvml {
    fn open(&mut self, address: &str) -> Result<Device, String> {
        if let Some(device) = self.device {
            return Ok(device);
        }
        if self.library.is_none() {
            self.library = Some(Library::load().map_err(|err| err.to_string())?);
        }
        let library = self.library.as_ref().ok_or("not loaded")?;
        let address = CString::new(address).map_err(|err| err.to_string())?;
        let mut device: Device = std::ptr::null_mut();
        // SAFETY: the address is a C string and the handle is written to a local; a successful init is undone on
        // failure here, and in `close` otherwise.
        unsafe {
            let code = (library.init)();
            if code != SUCCESS {
                return Err(format!("nvmlInit: error {code}"));
            }
            let code = (library.handle)(address.as_ptr(), &mut device);
            if code != SUCCESS {
                (library.shutdown)();
                return Err(format!("no handle for the card: error {code}"));
            }
        }
        self.device = Some(device);
        Ok(device)
    }
}

/// The processes with a context of one kind on the card. Empty when the list can't be had.
fn list(function: List, device: Device) -> Vec<ProcessInfo> {
    let mut found = vec![ProcessInfo::default(); 64];
    // Twice: more may have come between being told how many there are and asking for them.
    for _ in 0..2 {
        let mut count = found.len() as c_uint;
        // SAFETY: `count` is the room there is in `found`.
        match unsafe { function(device, &mut count, found.as_mut_ptr()) } {
            SUCCESS => {
                found.truncate(count as usize);
                return found;
            }
            INSUFFICIENT_SIZE => found.resize(count as usize + 16, ProcessInfo::default()),
            _ => break,
        }
    }
    Vec::new()
}

/// What each process does with the card, from the lists of those with a context (a process that draws and computes
/// is in both) and the samples of those that ran, newer than the last ones seen. `sampled` is false when the card
/// gives no samples at all, and then nothing is said of how busy each keeps it.
fn tally(contexts: &[ProcessInfo], samples: &[Sample], sampled: bool) -> HashMap<u32, CardUse> {
    let mut found: HashMap<u32, CardUse> = HashMap::new();
    for context in contexts {
        let memory = (context.used_memory != NOT_AVAILABLE).then_some(context.used_memory);
        found.entry(context.pid).or_insert(CardUse {
            busy: sampled.then_some(0.0),
            memory,
        });
    }
    let mut newest: HashMap<u32, &Sample> = HashMap::new();
    for sample in samples {
        let kept = newest.entry(sample.pid).or_insert(sample);
        if sample.time > kept.time {
            *kept = sample;
        }
    }
    for (pid, sample) in newest {
        // Its busiest engine: a video player may draw nothing and keep the decoder at work.
        let busy = sample.sm.max(sample.encoder).max(sample.decoder).min(100);
        found.entry(pid).or_default().busy = Some(f64::from(busy));
    }
    found
}

impl Driver for Nvml {
    fn ask(&mut self, address: &str) -> Option<Asked> {
        let device = match self.open(address) {
            Ok(device) => device,
            Err(err) => {
                if !self.told {
                    self.told = true;
                    eprintln!("stats: not asking the graphics card: {err}");
                }
                return None;
            }
        };
        let library = self.library.as_ref()?;
        let mut utilization = Utilization::default();
        let mut memory = Memory::default();
        let mut milliwatts: c_uint = 0;
        let mut samples = vec![Sample::default(); 256];
        let mut count = samples.len() as c_uint;
        // SAFETY: every out-pointer is a local of the type `nvml.h` names, and `count` is the room in `samples`.
        let (busy, used, watts, sampled) = unsafe {
            (
                (library.utilization)(device, &mut utilization),
                (library.memory)(device, &mut memory),
                (library.power)(device, &mut milliwatts),
                (library.samples)(device, samples.as_mut_ptr(), &mut count, self.since),
            )
        };
        samples.truncate(if sampled == SUCCESS {
            count as usize
        } else {
            0
        });
        samples.retain(|sample| sample.time > self.since);
        self.since = samples
            .iter()
            .map(|sample| sample.time)
            .fold(self.since, c_ulonglong::max);
        let mut contexts = list(library.graphics, device);
        contexts.extend(list(library.compute, device));
        // Not found: nothing ran since the last samples.
        let sampled = sampled == SUCCESS || sampled == NOT_FOUND;
        Some(Asked {
            busy: (busy == SUCCESS).then_some(f64::from(utilization.gpu)),
            memory: (used == SUCCESS).then_some((memory.used, memory.total)),
            watts: (watts == SUCCESS).then(|| f64::from(milliwatts) / 1000.0),
            sampled,
            processes: tally(&contexts, &samples, sampled),
        })
    }

    fn close(&mut self) {
        if self.device.take().is_some()
            && let Some(library) = &self.library
        {
            // SAFETY: undoes the `nvmlInit` in `open`; the handle has been dropped.
            unsafe { (library.shutdown)() };
        }
    }
}

#[cfg(test)]
mod tests {
    use std::mem::{offset_of, size_of};

    use super::*;

    /// As a C compiler lays `nvml.h`'s structures out on x86-64.
    #[test]
    fn the_structures_are_laid_out_as_nvml_has_them() {
        assert_eq!(size_of::<Utilization>(), 8);
        assert_eq!(size_of::<Memory>(), 24);
        assert_eq!(size_of::<ProcessInfo>(), 24);
        assert_eq!(offset_of!(ProcessInfo, used_memory), 8);
        assert_eq!(size_of::<Sample>(), 32);
        assert_eq!(offset_of!(Sample, time), 8);
        assert_eq!(offset_of!(Sample, sm), 16);
    }

    #[test]
    fn what_each_process_does_is_put_together_from_the_lists_and_the_samples() {
        let context = |pid, used_memory| ProcessInfo {
            pid,
            used_memory,
            ..ProcessInfo::default()
        };
        let sample = |pid, time, sm, decoder| Sample {
            pid,
            time,
            sm,
            decoder,
            ..Sample::default()
        };
        // 10 draws and computes, 11 is open and idle, 12's memory is not known.
        let contexts = [
            context(10, 100),
            context(11, 80),
            context(12, NOT_AVAILABLE),
            context(10, 100),
        ];
        // 10's newest sample counts; a video only player is busy in its decoder; 13 has ended since it ran.
        let samples = [
            sample(10, 2, 64, 0),
            sample(10, 1, 90, 0),
            sample(12, 2, 3, 40),
            sample(13, 2, 5, 0),
        ];
        let used = |busy, memory| CardUse { busy, memory };
        assert_eq!(
            tally(&contexts, &samples, true),
            HashMap::from([
                (10, used(Some(64.0), Some(100))),
                (11, used(Some(0.0), Some(80))),
                (12, used(Some(40.0), None)),
                (13, used(Some(5.0), None)),
            ])
        );
        assert_eq!(
            tally(&contexts[..2], &[], false),
            HashMap::from([(10, used(None, Some(100))), (11, used(None, Some(80)))])
        );
    }
}
