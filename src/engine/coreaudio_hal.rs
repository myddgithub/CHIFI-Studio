//! Core Audio HAL helpers for the desktop Mac output path.
//! Hog mode is the practical exclusive: this process owns the device until
//! the stream closes. Sample-rate lists come from the device itself.

#![cfg(target_os = "macos")]

use anyhow::{anyhow, Result};
use core_foundation_sys::base::CFRelease;
use core_foundation_sys::string::{
    kCFStringEncodingUTF8, CFStringGetCString, CFStringGetCStringPtr, CFStringRef,
};
use coreaudio_sys::{
    kAudioDevicePropertyAvailableNominalSampleRates, kAudioDevicePropertyDeviceNameCFString,
    kAudioDevicePropertyHogMode, kAudioDevicePropertyNominalSampleRate,
    kAudioDevicePropertyScopeOutput, kAudioDevicePropertyStreamConfiguration,
    kAudioHardwarePropertyDevices, kAudioObjectPropertyElementMaster,
    kAudioObjectPropertyScopeGlobal, kAudioObjectSystemObject, pid_t, AudioBufferList,
    AudioDeviceID, AudioObjectGetPropertyData, AudioObjectGetPropertyDataSize, AudioObjectID,
    AudioObjectPropertyAddress, AudioObjectSetPropertyData, AudioValueRange,
};
use std::mem;
use std::os::raw::c_char;
use std::ptr::{null, null_mut};

fn address(selector: u32, scope: u32) -> AudioObjectPropertyAddress {
    AudioObjectPropertyAddress {
        mSelector: selector,
        mScope: scope,
        mElement: kAudioObjectPropertyElementMaster,
    }
}

fn get_pod<T: Copy>(id: AudioObjectID, selector: u32, scope: u32) -> Result<T> {
    let addr = address(selector, scope);
    let mut value = unsafe { mem::zeroed::<T>() };
    let mut size = mem::size_of::<T>() as u32;
    let status = unsafe {
        AudioObjectGetPropertyData(
            id,
            &addr,
            0,
            null(),
            &mut size,
            &mut value as *mut T as *mut _,
        )
    };
    if status != 0 {
        return Err(anyhow!("Core Audio get {selector:#x} failed ({status})"));
    }
    Ok(value)
}

fn device_ids() -> Result<Vec<AudioDeviceID>> {
    let addr = address(
        kAudioHardwarePropertyDevices,
        kAudioObjectPropertyScopeGlobal,
    );
    let mut size = 0u32;
    let status = unsafe {
        AudioObjectGetPropertyDataSize(kAudioObjectSystemObject, &addr, 0, null(), &mut size)
    };
    if status != 0 {
        return Err(anyhow!("Core Audio device list size failed ({status})"));
    }
    let count = size as usize / mem::size_of::<AudioDeviceID>();
    let mut ids = vec![0 as AudioDeviceID; count];
    let status = unsafe {
        AudioObjectGetPropertyData(
            kAudioObjectSystemObject,
            &addr,
            0,
            null(),
            &mut size,
            ids.as_mut_ptr() as *mut _,
        )
    };
    if status != 0 {
        return Err(anyhow!("Core Audio device list failed ({status})"));
    }
    Ok(ids)
}

/// All CoreAudio device ids in the same kAudioHardwarePropertyDevices order
/// that cpal's `Host::devices()` uses.
pub fn all_device_ids() -> Vec<AudioDeviceID> {
    device_ids().unwrap_or_default()
}

fn cfstring_to_string(cf: CFStringRef) -> Option<String> {
    if cf.is_null() {
        return None;
    }
    unsafe {
        let ptr = CFStringGetCStringPtr(cf, kCFStringEncodingUTF8);
        if !ptr.is_null() {
            return std::ffi::CStr::from_ptr(ptr)
                .to_str()
                .ok()
                .map(|s| s.to_string());
        }
        let mut buf = [0 as c_char; 256];
        let ok = CFStringGetCString(cf, buf.as_mut_ptr(), buf.len() as _, kCFStringEncodingUTF8);
        if ok == 0 {
            return None;
        }
        std::ffi::CStr::from_ptr(buf.as_ptr())
            .to_str()
            .ok()
            .map(|s| s.to_string())
    }
}

fn device_name(id: AudioDeviceID) -> Option<String> {
    let addr = address(
        kAudioDevicePropertyDeviceNameCFString,
        kAudioDevicePropertyScopeOutput,
    );
    let mut cf: CFStringRef = null();
    let mut size = mem::size_of::<CFStringRef>() as u32;
    let status = unsafe {
        AudioObjectGetPropertyData(
            id,
            &addr,
            0,
            null(),
            &mut size,
            &mut cf as *mut CFStringRef as *mut _,
        )
    };
    if status != 0 || cf.is_null() {
        return None;
    }
    let name = cfstring_to_string(cf).map(|name| name.trim().to_string());
    unsafe { CFRelease(cf as _) };
    name.filter(|name| !name.is_empty())
}

/// HAL id whose output name matches `want`, ignoring ASCII case.
pub fn device_id_named(want: &str) -> Option<AudioDeviceID> {
    let want = want.trim();
    if want.is_empty() {
        return None;
    }
    let ids = device_ids().ok()?;
    ids.into_iter().find(|id| {
        device_name(*id)
            .as_deref()
            .is_some_and(|name| name.eq_ignore_ascii_case(want))
    })
}

/// Output channels of one device, from kAudioDevicePropertyStreamConfiguration.
fn output_channels(id: AudioDeviceID) -> u32 {
    let addr = address(
        kAudioDevicePropertyStreamConfiguration,
        kAudioDevicePropertyScopeOutput,
    );
    let mut size = 0u32;
    let status = unsafe { AudioObjectGetPropertyDataSize(id, &addr, 0, null(), &mut size) };
    if status != 0 || size == 0 {
        return 0;
    }
    let mut buf = vec![0u8; size as usize];
    let status = unsafe {
        AudioObjectGetPropertyData(id, &addr, 0, null(), &mut size, buf.as_mut_ptr() as *mut _)
    };
    if status != 0 {
        return 0;
    }
    unsafe {
        let list = buf.as_ptr() as *const AudioBufferList;
        let count = (*list).mNumberBuffers as usize;
        if count == 0 {
            return 0;
        }
        let buffers = std::slice::from_raw_parts((*list).mBuffers.as_ptr(), count);
        buffers.iter().map(|b| b.mNumberChannels).sum()
    }
}

/// Output-capable HAL id matching `want`, ignoring ASCII case. USB DACs can
/// expose a second endpoint with the same name for input; only the one with
/// output channels is returned.
pub fn output_device_id_named(want: &str) -> Option<AudioDeviceID> {
    let want = want.trim();
    if want.is_empty() {
        return None;
    }
    let ids = device_ids().ok()?;
    ids.into_iter().find(|id| {
        output_channels(*id) > 0
            && device_name(*id)
                .as_deref()
                .is_some_and(|name| name.eq_ignore_ascii_case(want))
    })
}

/// Names of all CoreAudio devices that have at least one output channel.
pub fn output_device_names() -> Vec<String> {
    let Ok(ids) = device_ids() else {
        return Vec::new();
    };
    let mut names: Vec<String> = ids
        .into_iter()
        .filter(|id| output_channels(*id) > 0)
        .filter_map(device_name)
        .collect();
    names.sort_by_key(|name| name.to_lowercase());
    names.dedup();
    names
}

pub fn output_channels_for_name(name: &str) -> Option<u32> {
    output_device_id_named(name).map(output_channels)
}

/// True when this CoreAudio object id is a device with at least one output channel.
pub fn is_output_device_id(id: u32) -> bool {
    output_channels(id as AudioDeviceID) > 0
}

fn nominal_rate_ranges(id: AudioDeviceID) -> Vec<(f64, f64)> {
    let addr = address(
        kAudioDevicePropertyAvailableNominalSampleRates,
        kAudioObjectPropertyScopeGlobal,
    );
    let mut size = 0u32;
    let status = unsafe { AudioObjectGetPropertyDataSize(id, &addr, 0, null(), &mut size) };
    if status != 0 || size == 0 {
        return Vec::new();
    }
    let count = size as usize / mem::size_of::<AudioValueRange>();
    let mut ranges = vec![
        AudioValueRange {
            mMinimum: 0.0,
            mMaximum: 0.0
        };
        count
    ];
    let status = unsafe {
        AudioObjectGetPropertyData(
            id,
            &addr,
            0,
            null(),
            &mut size,
            ranges.as_mut_ptr() as *mut _,
        )
    };
    if status != 0 {
        return Vec::new();
    }
    ranges.iter().map(|r| (r.mMinimum, r.mMaximum)).collect()
}

/// Discrete nominal rates the device lists for output.
pub fn nominal_rates(id: AudioDeviceID) -> Vec<u32> {
    let pairs = nominal_rate_ranges(id);
    super::mac_rate::expand_rate_ranges(&pairs)
}

/// Current nominal rate of the named output device.
pub fn nominal_rate_for_name(name: &str) -> Option<u32> {
    let id = output_device_id_named(name)?;
    let rate: f64 = get_pod(
        id,
        kAudioDevicePropertyNominalSampleRate,
        kAudioObjectPropertyScopeGlobal,
    )
    .ok()?;
    if rate.is_finite() && rate > 0.0 {
        Some(rate.round() as u32)
    } else {
        None
    }
}

/// Set `kAudioDevicePropertyNominalSampleRate` directly, accepting any rate
/// inside a range the device lists. cpal 0.15 rejects ranges whose minimum
/// and maximum differ, so this path is used before handing the device to cpal.
/// Returning `Ok(false)` means the device is missing or does not list the rate.
pub fn set_nominal_rate_for_name(name: &str, rate: u32) -> Result<bool> {
    let Some(id) = output_device_id_named(name) else {
        return Ok(false);
    };
    let target = rate as f64;
    let ranges = nominal_rate_ranges(id);
    if ranges.is_empty()
        || !ranges
            .iter()
            .any(|(lo, hi)| target >= *lo - 0.5 && target <= *hi + 0.5)
    {
        return Ok(false);
    }
    let addr = address(
        kAudioDevicePropertyNominalSampleRate,
        kAudioObjectPropertyScopeGlobal,
    );
    let status = unsafe {
        AudioObjectSetPropertyData(
            id,
            &addr,
            0,
            null(),
            mem::size_of::<f64>() as u32,
            &target as *const f64 as *const _,
        )
    };
    if status != 0 {
        return Err(anyhow!("Core Audio set nominal rate failed ({status})"));
    }
    let now: f64 = get_pod(
        id,
        kAudioDevicePropertyNominalSampleRate,
        kAudioObjectPropertyScopeGlobal,
    )?;
    Ok((now - target).abs() < 1.0)
}

pub fn supported_rates_for_name(name: &str) -> Vec<u32> {
    output_device_id_named(name)
        .map(nominal_rates)
        .unwrap_or_default()
}

/// Owns hog mode on one device. Dropping it releases the device when this
/// process is still the hog owner.
pub struct HogGuard {
    device_id: AudioDeviceID,
}

impl HogGuard {
    /// Take exclusive access. `Ok(None)` means the device refused hog mode.
    pub fn acquire_named(name: &str) -> Result<Option<Self>> {
        let Some(id) = output_device_id_named(name) else {
            return Ok(None);
        };
        Self::acquire(id)
    }

    pub fn acquire(id: AudioDeviceID) -> Result<Option<Self>> {
        let current: pid_t = get_pod(
            id,
            kAudioDevicePropertyHogMode,
            kAudioObjectPropertyScopeGlobal,
        )
        .unwrap_or(-1);
        let me = unsafe { libc_getpid() };
        if current == me {
            return Ok(Some(Self { device_id: id }));
        }
        if current != -1 {
            return Ok(None);
        }
        let addr = address(kAudioDevicePropertyHogMode, kAudioObjectPropertyScopeGlobal);
        let pid = me;
        let status = unsafe {
            AudioObjectSetPropertyData(
                id,
                &addr,
                0,
                null(),
                mem::size_of::<pid_t>() as u32,
                &pid as *const pid_t as *const _,
            )
        };
        if status != 0 {
            return Ok(None);
        }
        let now: pid_t = get_pod(
            id,
            kAudioDevicePropertyHogMode,
            kAudioObjectPropertyScopeGlobal,
        )
        .unwrap_or(-1);
        if now == me {
            Ok(Some(Self { device_id: id }))
        } else {
            Ok(None)
        }
    }
}

impl Drop for HogGuard {
    fn drop(&mut self) {
        let me = unsafe { libc_getpid() };
        let current: pid_t = get_pod(
            self.device_id,
            kAudioDevicePropertyHogMode,
            kAudioObjectPropertyScopeGlobal,
        )
        .unwrap_or(-1);
        if current != me {
            return;
        }
        let addr = address(kAudioDevicePropertyHogMode, kAudioObjectPropertyScopeGlobal);
        let release: pid_t = -1;
        unsafe {
            let _ = AudioObjectSetPropertyData(
                self.device_id,
                &addr,
                0,
                null_mut(),
                mem::size_of::<pid_t>() as u32,
                &release as *const pid_t as *const _,
            );
        }
    }
}

unsafe fn libc_getpid() -> pid_t {
    extern "C" {
        fn getpid() -> i32;
    }
    getpid()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_at_least_one_output_device_on_this_mac() {
        let ids = device_ids().expect("Core Audio device list");
        assert!(
            !ids.is_empty(),
            "this Mac should expose a Core Audio device"
        );
        let named = ids.iter().find_map(|id| device_name(*id));
        assert!(named.is_some(), "an output device should have a name");
    }

    #[test]
    fn default_output_lists_nominal_rates() {
        let ids = device_ids().expect("Core Audio device list");
        let rates: Vec<u32> = ids.iter().copied().flat_map(nominal_rates).collect();
        assert!(
            rates.iter().any(|r| *r >= 44_100),
            "expected a PCM rate from Core Audio, got {rates:?}"
        );
    }
}
