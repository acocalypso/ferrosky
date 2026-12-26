// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

// The windows-rs implement macro emits these attributes and pointer casts.
#![allow(clippy::inline_always, clippy::ref_as_ptr)]

use std::cell::RefCell;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::thread::{self, ThreadId};
use std::time::Instant;

use super::*;
use windows::Win32::Foundation::{E_FAIL, E_INVALIDARG, HWND};
use windows::Win32::System::Com::{
    APTTYPE, APTTYPE_MAINSTA, APTTYPE_STA, APTTYPEQUALIFIER, CoGetApartmentType, IDispatch_Impl,
    ITypeInfo,
};
use windows::Win32::System::Ole::{SafeArrayCreateVector, SafeArrayDestroy, SafeArrayPutElement};
use windows::Win32::UI::WindowsAndMessaging::{KillTimer, SetTimer};
use windows::core::implement;

use crate::driver::Device;

thread_local! {
    static TIMER_COUNT: RefCell<Option<Arc<AtomicU32>>> = const { RefCell::new(None) };
}

#[implement(IDispatch)]
struct Fixture {
    owner: ThreadId,
}

impl IDispatch_Impl for Fixture_Impl {
    fn GetTypeInfoCount(&self) -> windows::core::Result<u32> {
        Ok(0)
    }

    fn GetTypeInfo(&self, _i: u32, _lcid: u32) -> windows::core::Result<ITypeInfo> {
        Err(E_NOTIMPL.into())
    }

    fn GetIDsOfNames(
        &self,
        _iid: *const GUID,
        names: *const PCWSTR,
        count: u32,
        _lcid: u32,
        out: *mut i32,
    ) -> windows::core::Result<()> {
        if count != 1 || names.is_null() || out.is_null() {
            return Err(E_INVALIDARG.into());
        }
        // SAFETY: The caller supplied one readable COM name and one output slot.
        let name = unsafe { (*names).to_string()? };
        let id = match name.as_str() {
            "CheckAffinity" => 1,
            "SetupDialog" => 2,
            "ShutdownTimer" => 3,
            "AscomError" => 4,
            "SupportedActions" => 5,
            "Action" => 6,
            _ => return Err(DISP_E_UNKNOWNNAME.into()),
        };
        // SAFETY: The validated pointer is the caller's single writable output slot.
        unsafe { out.write(id) };
        Ok(())
    }

    fn Invoke(
        &self,
        member: i32,
        _iid: *const GUID,
        _lcid: u32,
        _flags: DISPATCH_FLAGS,
        params: *const DISPPARAMS,
        value: *mut VARIANT,
        exception: *mut EXCEPINFO,
        _arg_error: *mut u32,
    ) -> windows::core::Result<()> {
        let mut apartment = APTTYPE::default();
        let mut qualifier = APTTYPEQUALIFIER::default();
        // SAFETY: Both outputs are writable on this thread.
        unsafe { CoGetApartmentType(&raw mut apartment, &raw mut qualifier)? };
        if self.owner != thread::current().id()
            || !matches!(apartment, APTTYPE_MAINSTA | APTTYPE_STA)
        {
            return Err(E_FAIL.into());
        }

        match member {
            1 if !value.is_null() => {
                // SAFETY: Invoke provides a writable result VARIANT.
                unsafe {
                    value.write(
                        encode(ComValue::Int(7)).map_err(|_| windows::core::Error::from(E_FAIL))?,
                    );
                };
                Ok(())
            }
            2 => {
                let _timer = schedule_timer()?;
                let deadline = Instant::now() + Duration::from_secs(2);
                while !timer_fired() && Instant::now() < deadline {
                    pump();
                    thread::yield_now();
                }
                if timer_fired() {
                    Ok(())
                } else {
                    Err(E_FAIL.into())
                }
            }
            3 => {
                let timer = schedule_timer()?;
                // Leave one callback pending for the worker's post-dispatch pump. Windows rounds
                // timer periods up to the system tick (about 15.6 ms), so a 10 ms timer can
                // first be due after about 31 ms; wait past two ticks so WM_TIMER is ready.
                thread::sleep(Duration::from_millis(50));
                std::mem::forget(timer);
                Ok(())
            }
            4 if !exception.is_null() => {
                // SAFETY: Invoke provides writable EXCEPINFO for this exception.
                unsafe {
                    (*exception).scode = 0x8004_0401_u32.cast_signed();
                    (*exception).bstrDescription =
                        ManuallyDrop::new(BSTR::from("fixture invalid value"));
                }
                Err(DISP_E_EXCEPTION.into())
            }
            5 if !value.is_null() => {
                // SAFETY: The result points to the caller's writable VARIANT.
                unsafe { value.write(action_names()?) };
                Ok(())
            }
            6 if !params.is_null() && !value.is_null() => {
                // SAFETY: Invoke supplied live parameters. Two reversed arguments are required.
                let params = unsafe { &*params };
                if params.cArgs != 2 || params.rgvarg.is_null() {
                    return Err(E_INVALIDARG.into());
                }
                let args = unsafe { std::slice::from_raw_parts(params.rgvarg, 2) };
                let action = decode(&args[1], false).map_err(|_| E_INVALIDARG)?;
                let parameters = decode(&args[0], false).map_err(|_| E_INVALIDARG)?;
                if action != ComValue::Text("Echo".to_owned()) {
                    return Err(E_INVALIDARG.into());
                }
                let ComValue::Text(parameters) = parameters else {
                    return Err(E_INVALIDARG.into());
                };
                let echoed =
                    encode(ComValue::Text(format!("echo: {parameters}"))).map_err(|_| E_FAIL)?;
                // SAFETY: Transfer ownership to the Invoke caller's writable VARIANT.
                unsafe { value.write(echoed) };
                Ok(())
            }
            _ => Err(DISP_E_MEMBERNOTFOUND.into()),
        }
    }
}

fn action_names() -> windows::core::Result<VARIANT> {
    let name = BSTR::from("Echo");
    let index = 0;
    // SAFETY: The vector is owned here and receives one valid BSTR. SafeArrayPutElement
    // makes its own copy. On success, the VARIANT transfers ownership of the array.
    unsafe {
        let array = SafeArrayCreateVector(VT_BSTR, index, 1);
        if array.is_null() {
            return Err(E_FAIL.into());
        }
        if let Err(error) = SafeArrayPutElement(array, &raw const index, name.as_ptr().cast()) {
            let _ = SafeArrayDestroy(array);
            return Err(error);
        }
        let mut result = VARIANT::default();
        let data = &mut *result.Anonymous.Anonymous;
        data.vt = VARENUM(VT_ARRAY.0 | VT_BSTR.0);
        data.Anonymous.parray = array;
        Ok(result)
    }
}

#[tokio::test]
async fn supported_action_validates_parameters_and_keeps_returned_text() {
    let mut device = Device::new(
        "unused fixture".to_owned(),
        ferrosky_ascom_model::DeviceType::Camera,
    )
    .unwrap();
    device
        .com
        .0
        .call(|apartment| {
            apartment.device = Some(
                Fixture {
                    owner: thread::current().id(),
                }
                .into(),
            );
            Ok(())
        })
        .await
        .unwrap();

    let props = device.properties().await.unwrap();
    assert_eq!(props[0].name, "action.echo");
    assert_eq!(props[0].value, "");
    device
        .set_properties(serde_json::Map::from_iter([(
            "action.ECHO".to_owned(),
            serde_json::json!("hello"),
        )]))
        .await
        .unwrap();
    assert_eq!(device.properties().await.unwrap()[0].value, "echo: hello");
    assert_eq!(
        device
            .set_properties(serde_json::Map::from_iter([(
                "action.echo".to_owned(),
                serde_json::json!(1)
            ),]))
            .await
            .unwrap_err()
            .kind,
        ErrorKind::InvalidArgument
    );
    assert_eq!(device.properties().await.unwrap()[0].value, "echo: hello");
    device.com.shutdown().await.unwrap();
}

struct Timer(usize);

fn timer_fired() -> bool {
    TIMER_COUNT.with_borrow(|count| {
        count
            .as_ref()
            .is_some_and(|count| count.load(Ordering::Acquire) > 0)
    })
}

impl Drop for Timer {
    fn drop(&mut self) {
        // SAFETY: SetTimer returned this thread-owned ID.
        let _ = unsafe { KillTimer(None, self.0) };
    }
}

fn schedule_timer() -> windows::core::Result<Timer> {
    // SAFETY: The callback only accesses thread-local test state and kills its own timer.
    let timer = unsafe { SetTimer(None, 0, 10, Some(timer_callback)) };
    if timer == 0 {
        Err(windows::core::Error::from_thread())
    } else {
        Ok(Timer(timer))
    }
}

unsafe extern "system" fn timer_callback(_window: HWND, _message: u32, timer: usize, _time: u32) {
    TIMER_COUNT.with_borrow(|count| {
        if let Some(count) = count {
            count.fetch_add(1, Ordering::Release);
        }
    });
    // SAFETY: This callback receives the ID of the timer on this test apartment.
    let _ = unsafe { KillTimer(None, timer) };
}

#[tokio::test(flavor = "multi_thread")]
async fn concurrent_dispatch_uses_one_sta_and_pumps_setup_and_shutdown() {
    tokio::time::timeout(Duration::from_secs(10), async {
        let device = Arc::new(ComDevice::deferred().unwrap());
        let callbacks = Arc::new(AtomicU32::new(0));
        let sta_count = callbacks.clone();
        device
            .0
            .call(move |apartment| {
                TIMER_COUNT.set(Some(sta_count));
                apartment.device = Some(
                    Fixture {
                        owner: thread::current().id(),
                    }
                    .into(),
                );
                Ok(())
            })
            .await
            .unwrap();

        let mut jobs = tokio::task::JoinSet::new();
        for _ in 0..50 {
            let device = device.clone();
            jobs.spawn(async move { device.call("CheckAffinity", Vec::new()).await.unwrap() });
        }
        while let Some(job) = jobs.join_next().await {
            assert_eq!(job.unwrap(), ComValue::Int(7));
        }

        let error = device.call("AscomError", Vec::new()).await.unwrap_err();
        assert_eq!(error.kind, ErrorKind::InvalidArgument);
        assert_eq!(
            error
                .source
                .unwrap()
                .downcast_ref::<AscomError>()
                .unwrap()
                .raw(),
            0x8004_0401_u32.cast_signed()
        );
        device.setup_dialog().await.unwrap();
        assert_eq!(callbacks.load(Ordering::Acquire), 1);
        device
            .0
            .call(|apartment| {
                apartment
                    .invoke("ShutdownTimer", DISPATCH_METHOD, Vec::new())
                    .map(|_| ())
            })
            .await
            .unwrap();
        let device = Arc::into_inner(device).unwrap();
        device.shutdown().await.unwrap();
        assert_eq!(callbacks.load(Ordering::Acquire), 2);
    })
    .await
    .unwrap();
}
