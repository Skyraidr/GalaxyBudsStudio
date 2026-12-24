//! Windows CoreAudio (`IMMDeviceEnumerator`, `IPropertyStore`) endpoint enumeration,
//! Galaxy Buds / virtual cable heuristics, default-render (`eConsole` + `eCommunications`)
//! hijack detection, and SysFx inspection with read-only `HKLM\...\MMDevices\Audio\Capture\{id}\FxProperties` fallback.

#![cfg(windows)]

use wasapi::{Device, DeviceEnumerator, Direction, Role};
use windows::core::{GUID, PCWSTR};
use windows::Win32::Foundation::PROPERTYKEY;
use windows::Win32::System::Com::STGM_READ;
use windows::Win32::System::Registry::{
    RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_LOCAL_MACHINE, KEY_READ, REG_DWORD,
    REG_SZ, REG_VALUE_TYPE,
};
use windows::Win32::System::Variant::{VT_LPWSTR, VT_UI4};

use crate::state_machine::{
    classify_galaxy_buds, classify_virtual_cable, extract_mmdevice_guid, AudioEndpointInfo,
    EndpointDirection, WasapiEnumerationResult,
};

/// `PKEY_AudioEndpoint_Disable_SysFx`: `{1da5d803-d492-4edd-8c23-e0c0ffee7f0e}, 5`
/// Value `1` = SysFx explicitly disabled (`ENDPOINT_SYSFX_DISABLED`); `0` = enabled.
const PKEY_AUDIOENDPOINT_DISABLE_SYSFX: PROPERTYKEY = PROPERTYKEY {
    fmtid: GUID::from_u128(0x1da5d803_d492_4edd_8c23_e0c0ffee7f0e),
    pid: 5,
};

/// `PKEY_FX_ModeEffectClsid`: `{d04e05a6-594b-4fb6-a80d-01af5eed7d1d}, 6`
const PKEY_FX_MODE_EFFECT_CLSID: PROPERTYKEY = PROPERTYKEY {
    fmtid: GUID::from_u128(0xd04e05a6_594b_4fb6_a80d_01af5eed7d1d),
    pid: 6,
};

/// `PKEY_FX_EndpointEffectClsid`: `{d04e05a6-594b-4fb6-a80d-01af5eed7d1d}, 7`
const PKEY_FX_ENDPOINT_EFFECT_CLSID: PROPERTYKEY = PROPERTYKEY {
    fmtid: GUID::from_u128(0xd04e05a6_594b_4fb6_a80d_01af5eed7d1d),
    pid: 7,
};

/// `PKEY_CompositeFX_ModeEffectClsid`: `{d04e05a6-594b-4fb6-a80d-01af5eed7d1d}, 14`
const PKEY_COMPOSITEFX_MODE_EFFECT_CLSID: PROPERTYKEY = PROPERTYKEY {
    fmtid: GUID::from_u128(0xd04e05a6_594b_4fb6_a80d_01af5eed7d1d),
    pid: 14,
};

fn to_wide_nul(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(core::iter::once(0)).collect()
}

/// Read-only `KEY_READ` fallback inspecting
/// `HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\MMDevices\Audio\Capture\{id}\FxProperties`
/// for `PKEY_AudioEndpoint_Disable_SysFx` (`{1da5d803-d492-4edd-8c23-e0c0ffee7f0e},5`) and
/// Windows Voice Clarity / ModeEffect / EndpointEffect APO CLSIDs.
pub fn inspect_fxproperties_registry(endpoint_id: &str) -> Option<bool> {
    let guid = extract_mmdevice_guid(endpoint_id)?;
    let subkey = format!(
        "SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\MMDevices\\Audio\\Capture\\{guid}\\FxProperties"
    );
    let subkey_w = to_wide_nul(&subkey);

    let mut hkey = HKEY::default();
    let open_res = unsafe {
        RegOpenKeyExW(
            HKEY_LOCAL_MACHINE,
            PCWSTR(subkey_w.as_ptr()),
            Some(0),
            KEY_READ,
            &mut hkey,
        )
    };
    if open_res.is_err() {
        return None;
    }

    let result = inspect_fxproperties_hkey(hkey);
    let _ = unsafe { RegCloseKey(hkey) };
    result
}

fn inspect_fxproperties_hkey(hkey: HKEY) -> Option<bool> {
    // 1. Check PKEY_AudioEndpoint_Disable_SysFx (`{1da5d803-d492-4edd-8c23-e0c0ffee7f0e},5`)
    let disable_key = to_wide_nul("{1da5d803-d492-4edd-8c23-e0c0ffee7f0e},5");
    let mut val_type = REG_VALUE_TYPE::default();
    let mut dword_val = 0u32;
    let mut cb = core::mem::size_of::<u32>() as u32;
    let q = unsafe {
        RegQueryValueExW(
            hkey,
            PCWSTR(disable_key.as_ptr()),
            None,
            Some(&mut val_type),
            Some((&mut dword_val as *mut u32).cast::<u8>()),
            Some(&mut cb),
        )
    };
    if q.is_ok() && val_type == REG_DWORD {
        // 1 = ENDPOINT_SYSFX_DISABLED, 0 = ENDPOINT_SYSFX_ENABLED
        return Some(dword_val == 0);
    }

    // 2. Fallback: check whether any ModeEffect / EndpointEffect / CompositeFX APO CLSID is present.
    for value_name in [
        "{d04e05a6-594b-4fb6-a80d-01af5eed7d1d},6",
        "{d04e05a6-594b-4fb6-a80d-01af5eed7d1d},7",
        "{d04e05a6-594b-4fb6-a80d-01af5eed7d1d},14",
        "{d04e05a6-594b-4fb6-a80d-01af5eed7d1d},15",
    ] {
        let name_w = to_wide_nul(value_name);
        let mut vt = REG_VALUE_TYPE::default();
        let mut len = 0u32;
        let qr = unsafe {
            RegQueryValueExW(
                hkey,
                PCWSTR(name_w.as_ptr()),
                None,
                Some(&mut vt),
                None,
                Some(&mut len),
            )
        };
        if qr.is_ok() && len > 2 && (vt == REG_SZ || vt.0 == 7 /* REG_MULTI_SZ */) {
            return Some(true);
        }
    }

    None
}

/// Inspects an endpoint's `IPropertyStore` AND read-only `HKLM\...\FxProperties` registry subkey
/// for `PKEY_AudioEndpoint_Disable_SysFx` and Windows Voice Clarity / OEM audio enhancement APOs.
///
/// Returns `true` when Windows audio enhancements / SysFx are active on the endpoint.
pub fn inspect_endpoint_sysfx_enabled(device: &Device) -> bool {
    // Prefer the authoritative read-only FxProperties registry subkey when accessible (Windows 11
    // stores PKEY_AudioEndpoint_Disable_SysFx and Voice Clarity APO bindings under FxProperties).
    if let Ok(id) = device.get_id() {
        if let Some(enabled) = inspect_fxproperties_registry(&id) {
            return enabled;
        }
    }

    // Fallback to COM IMMDevice::OpenPropertyStore(STGM_READ).
    let imm = device.as_immdevice();
    let Ok(store) = (unsafe { imm.OpenPropertyStore(STGM_READ) }) else {
        return false;
    };

    if let Ok(pv) = unsafe { store.GetValue(&PKEY_AUDIOENDPOINT_DISABLE_SYSFX) } {
        if pv.vt() == VT_UI4 {
            let disabled = u32::try_from(&pv).unwrap_or(0);
            return disabled == 0;
        }
    }

    for key in [
        &PKEY_FX_MODE_EFFECT_CLSID,
        &PKEY_FX_ENDPOINT_EFFECT_CLSID,
        &PKEY_COMPOSITEFX_MODE_EFFECT_CLSID,
    ] {
        if let Ok(pv) = unsafe { store.GetValue(key) } {
            if pv.vt() == VT_LPWSTR {
                if !pv.to_string().trim().is_empty() {
                    return true;
                }
            } else if !pv.is_empty() {
                return true;
            }
        }
    }

    false
}

/// Checks whether EITHER the `eConsole` (default playback) OR `eCommunications` (default call
/// playback) render device is currently a virtual audio cable (e.g. VB-Cable `CABLE Input`).
pub fn is_default_render_virtual_cable(enumerator: &DeviceEnumerator) -> (bool, String) {
    let console_name = enumerator
        .get_default_device_for_role(Direction::Render, Role::Console)
        .and_then(|d| d.get_friendlyname())
        .unwrap_or_default();
    let comms_name = enumerator
        .get_default_device_for_role(Direction::Render, Role::Communications)
        .and_then(|d| d.get_friendlyname())
        .unwrap_or_default();

    let console_hijacked = classify_virtual_cable(&console_name);
    let comms_hijacked = classify_virtual_cable(&comms_name);

    let chosen_name = if console_hijacked {
        console_name
    } else if comms_hijacked {
        comms_name
    } else {
        console_name
    };
    (console_hijacked || comms_hijacked, chosen_name)
}

/// Queries the endpoint's mix format `(sample_rate_hz, channels)` via `IAudioClient::GetMixFormat()`
/// with fallback to `Device::get_device_format()`.
pub fn query_endpoint_mix_format(device: &Device) -> (u32, u16) {
    if let Ok(client) = device.get_iaudioclient() {
        if let Ok(fmt) = client.get_mixformat() {
            return (fmt.get_samplespersec(), fmt.get_nchannels());
        }
    }
    if let Ok(fmt) = device.get_device_format() {
        return (fmt.get_samplespersec(), fmt.get_nchannels());
    }
    (48_000, 1)
}

/// Enumerates all active Windows WASAPI capture and render endpoints.
pub fn enumerate_endpoints() -> WasapiEnumerationResult {
    let _ = wasapi::initialize_mta();
    let Ok(enumerator) = DeviceEnumerator::new() else {
        return WasapiEnumerationResult::default();
    };

    let default_capture_id = enumerator
        .get_default_device_for_role(Direction::Capture, Role::Communications)
        .or_else(|_| enumerator.get_default_device(Direction::Capture))
        .and_then(|d| d.get_id())
        .ok();

    let default_render_id = enumerator
        .get_default_device_for_role(Direction::Render, Role::Console)
        .or_else(|_| enumerator.get_default_device(Direction::Render))
        .and_then(|d| d.get_id())
        .ok();

    let (default_render_is_virtual_cable, default_render_name) =
        is_default_render_virtual_cable(&enumerator);

    let mut endpoints = Vec::new();

    for (dir, ep_dir, default_id) in [
        (Direction::Capture, EndpointDirection::Capture, &default_capture_id),
        (Direction::Render, EndpointDirection::Render, &default_render_id),
    ] {
        let Ok(collection) = enumerator.get_device_collection(dir) else {
            continue;
        };
        let Ok(count) = collection.get_nbr_devices() else {
            continue;
        };
        for idx in 0..count {
            let Ok(dev) = collection.get_device_at_index(idx) else {
                continue;
            };
            let Ok(id) = dev.get_id() else {
                continue;
            };
            let friendly_name = dev.get_friendlyname().unwrap_or_else(|_| id.clone());
            let (sample_rate_hz, channels) = query_endpoint_mix_format(&dev);
            let is_default = default_id.as_deref() == Some(id.as_str());
            let is_galaxy_buds = classify_galaxy_buds(&friendly_name);
            let is_virtual_cable = classify_virtual_cable(&friendly_name);
            let sysfx_enabled = if ep_dir == EndpointDirection::Capture {
                inspect_endpoint_sysfx_enabled(&dev)
            } else {
                false
            };

            endpoints.push(AudioEndpointInfo {
                id,
                friendly_name,
                direction: ep_dir,
                is_default,
                sample_rate_hz,
                channels,
                is_galaxy_buds,
                is_virtual_cable,
                sysfx_enabled,
            });
        }
    }

    WasapiEnumerationResult {
        endpoints,
        default_render_is_virtual_cable,
        default_render_name,
    }
}

/// Resolves a capture endpoint by explicit ID, falling back to an active Galaxy Buds capture
/// endpoint (if `prefer_galaxy_buds` is true) or the system default communications capture device.
pub fn resolve_capture_device(
    enumerator: &DeviceEnumerator,
    preferred_id: Option<&str>,
    prefer_galaxy_buds: bool,
) -> Option<Device> {
    if let Some(id) = preferred_id.filter(|s| !s.is_empty()) {
        if let Ok(dev) = enumerator.get_device(id) {
            if matches!(dev.get_state(), Ok(wasapi::DeviceState::Active)) {
                return Some(dev);
            }
        }
    }

    if prefer_galaxy_buds {
        if let Ok(col) = enumerator.get_device_collection(Direction::Capture) {
            if let Ok(n) = col.get_nbr_devices() {
                for i in 0..n {
                    if let Ok(dev) = col.get_device_at_index(i) {
                        if let Ok(name) = dev.get_friendlyname() {
                            if classify_galaxy_buds(&name) {
                                return Some(dev);
                            }
                        }
                    }
                }
            }
        }
    }

    enumerator
        .get_default_device_for_role(Direction::Capture, Role::Communications)
        .or_else(|_| enumerator.get_default_device(Direction::Capture))
        .ok()
}

/// Resolves a render endpoint by explicit ID, optionally preferring a virtual audio cable
/// (VB-Cable `CABLE Input`, Voicemeeter, etc.) when `prefer_virtual_cable` is true.
pub fn resolve_render_device(
    enumerator: &DeviceEnumerator,
    preferred_id: Option<&str>,
    prefer_virtual_cable: bool,
) -> Option<Device> {
    if let Some(id) = preferred_id.filter(|s| !s.is_empty()) {
        if let Ok(dev) = enumerator.get_device(id) {
            if matches!(dev.get_state(), Ok(wasapi::DeviceState::Active)) {
                return Some(dev);
            }
        }
    }

    if prefer_virtual_cable {
        if let Ok(col) = enumerator.get_device_collection(Direction::Render) {
            if let Ok(n) = col.get_nbr_devices() {
                for i in 0..n {
                    if let Ok(dev) = col.get_device_at_index(i) {
                        if let Ok(name) = dev.get_friendlyname() {
                            if classify_virtual_cable(&name) {
                                return Some(dev);
                            }
                        }
                    }
                }
            }
        }
    }

    enumerator
        .get_default_device_for_role(Direction::Render, Role::Console)
        .or_else(|_| enumerator.get_default_device(Direction::Render))
        .ok()
}
