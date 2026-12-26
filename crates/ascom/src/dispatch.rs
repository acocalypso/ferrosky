// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

#![allow(unsafe_code)] // Win32 FFI and tag-checked Automation unions are confined to this module.

use std::borrow::Cow;
use std::collections::HashMap;
use std::mem::ManuallyDrop;
use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use ferrosky_ascom_model::AscomError;
use ferrosky_core::error::{DeviceError, DeviceResult, ErrorKind};
use ferrosky_core::frame::{FramePool, Pixels};
use ferrosky_equipment::{AxisRate, DeviceThread};
use windows::Win32::Foundation::{
    DISP_E_EXCEPTION, DISP_E_MEMBERNOTFOUND, DISP_E_UNKNOWNNAME, E_NOTIMPL, RPC_E_DISCONNECTED,
    VARIANT_BOOL,
};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, CLSCTX_LOCAL_SERVER, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE,
    CoCreateInstance, CoInitializeEx, CoUninitialize, DISPATCH_FLAGS, DISPATCH_METHOD,
    DISPATCH_PROPERTYGET, DISPATCH_PROPERTYPUT, DISPPARAMS, EXCEPINFO, IDispatch,
};
use windows::Win32::System::Ole::{DISPID_NEWENUM, DISPID_PROPERTYPUT, DISPID_VALUE, IEnumVARIANT};
use windows::Win32::System::Variant::{
    VARENUM, VARIANT, VARIANT_0_0_0, VT_ARRAY, VT_BOOL, VT_BSTR, VT_BYREF, VT_DATE, VT_DISPATCH,
    VT_EMPTY, VT_ERROR, VT_I1, VT_I2, VT_I4, VT_I8, VT_INT, VT_NULL, VT_R4, VT_R8, VT_UI1, VT_UI2,
    VT_UI4, VT_UI8, VT_UINT, VT_UNKNOWN, VariantClear, VariantCopyInd,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, MSG, PM_REMOVE, PeekMessageW, TranslateMessage, WM_QUIT,
};
use windows::core::{BSTR, GUID, HRESULT, Interface, PCWSTR};

use crate::array::{Array, ArrayData, ArrayDimension, decode_array, decode_frame};
use crate::registry::{class_id, needs_helper};
use crate::remote::wire::{Reply, Request};
use crate::remote::{Helper, Remote};

const LOCALE_USER_DEFAULT: u32 = 0x0400;
pub(crate) const PUMP_INTERVAL: Duration = Duration::from_millis(10);

/// An Automation value that can cross the apartment boundary as owned Rust data.
#[derive(Debug, Clone, PartialEq)]
pub enum ComValue {
    /// Empty/null result, including a method returning no value.
    Empty,
    /// Boolean argument or result.
    Bool(bool),
    /// 16-bit signed integer argument or result.
    Short(i16),
    /// 32-bit signed integer argument or result.
    Int(i32),
    /// 64-bit signed integer argument or result.
    Long(i64),
    /// 64-bit unsigned integer argument or result.
    Unsigned(u64),
    /// Floating-point argument or result.
    Float(f64),
    /// Automation date, measured in days from 1899-12-30.
    Date(f64),
    /// Unicode string argument or result.
    Text(String),
    /// A COM array copied to Rust-owned storage.
    Array(Array),
}

/// Thread-safe handle for one ASCOM driver instance on its own COM apartment.
///
/// A driver that exists only as a 32-bit library runs in a [`Helper`] process; its apartment
/// thread in this process then only waits for the answers of the helper.
pub struct ComDevice(DeviceThread<Apartment>, Handle);

/// Tells the apartment thread that nobody waits for the driver any more.
struct Handle(Arc<AtomicBool>);

impl Drop for Handle {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}

impl ComDevice {
    /// Activate a registered ASCOM driver with an in-process or local server, or in the helper
    /// process if the driver is a 32-bit library.
    pub async fn open(prog_id: String) -> DeviceResult<Self> {
        let device = Self::deferred()?;
        device
            .0
            .call(move |apartment| apartment.open(prog_id))
            .await?;
        Ok(device)
    }

    /// Activate a registered driver in a process of `helper`, whatever its registration says.
    pub async fn open_in(helper: Helper, prog_id: String) -> DeviceResult<Self> {
        let device = Self::deferred()?;
        device
            .0
            .call(move |apartment| apartment.open_in(&helper, prog_id))
            .await?;
        Ok(device)
    }

    pub(crate) fn deferred() -> DeviceResult<Self> {
        let abandoned = Arc::new(AtomicBool::new(false));
        let handle = Handle(abandoned.clone());
        let thread = DeviceThread::spawn_pumped(
            "ferrosky-ascom-sta",
            PUMP_INTERVAL,
            move || Apartment::new(abandoned),
            |_| pump(),
        )?;
        Ok(Self(thread, handle))
    }

    /// Activate the driver unless this apartment already holds it. A driver whose helper
    /// process ended is activated in a new one.
    pub(crate) async fn ensure_active(&self, prog_id: String) -> DeviceResult<()> {
        self.0
            .call(move |apartment| {
                if apartment.remote.as_ref().is_some_and(Remote::is_lost) {
                    apartment.release_device();
                }
                if apartment.device.is_none() && apartment.remote.is_none() {
                    apartment.open(prog_id)?;
                }
                Ok(())
            })
            .await
    }

    /// Release the driver object, keeping the apartment for a later activation.
    pub(crate) async fn release(&self) -> DeviceResult<()> {
        self.0
            .call(|apartment| {
                apartment.release_device();
                Ok(())
            })
            .await
    }

    /// Read a property, with optional index arguments.
    pub async fn get(&self, name: &'static str, args: Vec<ComValue>) -> DeviceResult<ComValue> {
        self.invoke(name, DISPATCH_PROPERTYGET, args).await
    }

    /// Write a property.
    pub async fn set(&self, name: &'static str, value: ComValue) -> DeviceResult<()> {
        self.invoke(name, DISPATCH_PROPERTYPUT, vec![value])
            .await
            .map(|_| ())
    }

    /// Invoke an Automation method.
    pub async fn call(&self, name: &'static str, args: Vec<ComValue>) -> DeviceResult<ComValue> {
        self.invoke(name, DISPATCH_METHOD, args).await
    }

    /// Show the driver's native setup dialog on the owning apartment.
    pub async fn setup_dialog(&self) -> DeviceResult<()> {
        self.call("SetupDialog", Vec::new()).await.map(|_| ())
    }

    pub(crate) async fn image_pixels(
        &self,
        pool: FramePool,
        (width, height): (u32, u32),
    ) -> DeviceResult<Pixels> {
        let request = Request::Image {
            width,
            height,
            pool,
        };
        match self.request(request).await? {
            Reply::Image(pixels) => Ok(pixels),
            Reply::Value(_) => Err(unexpected_result("ImageArray type")),
        }
    }

    pub(crate) async fn strings(&self, name: &'static str) -> DeviceResult<Vec<String>> {
        match self.list(Request::Strings(name.into())).await? {
            ArrayData::Strings(values) => Ok(values),
            _ => Err(unexpected_result("string list type")),
        }
    }

    pub(crate) async fn tracking_rates(&self) -> DeviceResult<Vec<i32>> {
        match self.list(Request::TrackingRates).await? {
            ArrayData::I32(values) => Ok(values),
            _ => Err(unexpected_result("TrackingRates type")),
        }
    }

    pub(crate) async fn axis_rates(&self, axis: i32) -> DeviceResult<Vec<AxisRate>> {
        match self.list(Request::AxisRates(axis)).await? {
            ArrayData::F64(values) => Ok(values
                .as_chunks::<2>()
                .0
                .iter()
                .map(|&[min_deg_s, max_deg_s]| AxisRate {
                    min_deg_s,
                    max_deg_s,
                })
                .collect()),
            _ => Err(unexpected_result("AxisRates type")),
        }
    }

    async fn list(&self, request: Request) -> DeviceResult<ArrayData> {
        match self.request(request).await? {
            Reply::Value(ComValue::Array(Array { data, .. })) => Ok(data),
            _ => Err(unexpected_result("list type")),
        }
    }

    /// Release the driver and join its apartment thread without blocking Tokio.
    pub async fn shutdown(self) -> DeviceResult<()> {
        let Self(thread, handle) = self;
        drop(handle);
        tokio::task::spawn_blocking(move || thread.shutdown())
            .await
            .map_err(|error| {
                DeviceError::new(ErrorKind::Internal, error.to_string()).with_source(error)
            })
    }

    async fn invoke(
        &self,
        name: &'static str,
        flags: DISPATCH_FLAGS,
        args: Vec<ComValue>,
    ) -> DeviceResult<ComValue> {
        let request = Request::Invoke {
            name: Cow::Borrowed(name),
            flags,
            args,
        };
        match self.request(request).await? {
            Reply::Value(value) => Ok(value),
            Reply::Image(_) => Err(unexpected_result("image")),
        }
    }

    /// Run one request on the apartment, or in the helper process that holds the driver.
    pub(crate) async fn request(&self, request: Request) -> DeviceResult<Reply> {
        self.0
            .call(move |apartment| match &mut apartment.remote {
                Some(remote) => remote.call(request),
                None => apartment.perform(request),
            })
            .await
    }
}

fn list_of<T>(values: Vec<T>, data: fn(Vec<T>) -> ArrayData) -> Reply {
    Reply::Value(ComValue::Array(Array {
        dimensions: vec![ArrayDimension {
            lower: 0,
            len: values.len(),
        }],
        data: data(values),
    }))
}

struct Sta;

impl Sta {
    fn new() -> DeviceResult<Self> {
        // SAFETY: Runs on a fresh OS thread. Drop balances both S_OK and S_FALSE.
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) }
            .ok()
            .map_err(|error| {
                com_error(
                    "initializing ASCOM COM apartment",
                    error.code(),
                    &error.message(),
                )
            })?;
        pump();
        Ok(Self)
    }
}

impl Drop for Sta {
    fn drop(&mut self) {
        // SAFETY: DeviceThread drops this guard on the thread where it initialized COM.
        unsafe { CoUninitialize() };
    }
}

// Windows requires the first STA to outlive later STAs. Keep a pumped initial apartment
// until every device apartment has finished COM cleanup, including across overlapping open
// and close calls. This mutex is accessed only on the worker OS threads.
static FIRST_STA: Mutex<Option<FirstSta>> = Mutex::new(None);

struct FirstSta {
    worker: DeviceThread<Sta>,
    leases: usize,
}

struct FirstStaLease;

impl FirstStaLease {
    fn acquire() -> DeviceResult<Self> {
        let mut first = FIRST_STA.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(first) = first.as_mut() {
            first.leases += 1;
        } else {
            let worker = DeviceThread::spawn_pumped(
                "ferrosky-ascom-main-sta",
                PUMP_INTERVAL,
                Sta::new,
                |_| pump(),
            )?;
            futures::executor::block_on(worker.call(|_| Ok(())))?;
            *first = Some(FirstSta { worker, leases: 1 });
        }
        Ok(Self)
    }
}

impl Drop for FirstStaLease {
    fn drop(&mut self) {
        let mut first = FIRST_STA.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(state) = first.as_mut() {
            state.leases -= 1;
            if state.leases == 0
                && let Some(state) = first.take()
            {
                state.worker.shutdown();
            }
        }
    }
}

struct Apartment {
    device: Option<IDispatch>,
    /// The helper process, for a driver that cannot load here.
    remote: Option<Remote>,
    ids: HashMap<String, i32>,
    abandoned: Arc<AtomicBool>,
    // Fields drop in declaration order: first this worker balances COM, then the
    // shared initial apartment is allowed to terminate.
    _sta: Sta,
    _first_sta: FirstStaLease,
}

impl Apartment {
    fn new(abandoned: Arc<AtomicBool>) -> DeviceResult<Self> {
        let first_sta = FirstStaLease::acquire()?;
        Ok(Self {
            device: None,
            remote: None,
            ids: HashMap::new(),
            abandoned,
            _sta: Sta::new()?,
            _first_sta: first_sta,
        })
    }

    fn open(&mut self, prog_id: String) -> DeviceResult<()> {
        if needs_helper(&prog_id)? {
            self.open_in(&Helper::installed()?, prog_id)
        } else {
            self.activate(&prog_id)
        }
    }

    fn open_in(&mut self, helper: &Helper, prog_id: String) -> DeviceResult<()> {
        let mut remote = Remote::start(helper, self.abandoned.clone())?;
        remote.call(Request::Activate(prog_id))?;
        self.remote = Some(remote);
        Ok(())
    }

    /// Run one request on the driver object of this apartment.
    fn perform(&mut self, request: Request) -> DeviceResult<Reply> {
        pump();
        let result = match request {
            Request::Activate(prog_id) => self
                .activate(&prog_id)
                .map(|()| Reply::Value(ComValue::Empty)),
            Request::Release => {
                self.release_device();
                Ok(Reply::Value(ComValue::Empty))
            }
            Request::Invoke { name, flags, args } => {
                self.invoke(&name, flags, args).map(Reply::Value)
            }
            Request::Strings(name) => self
                .strings(&name)
                .map(|values| list_of(values, ArrayData::Strings)),
            Request::TrackingRates => self
                .tracking_rates()
                .map(|values| list_of(values, ArrayData::I32)),
            Request::AxisRates(axis) => self
                .axis_rates(axis)
                .map(|rates| list_of(rates.into_iter().flatten().collect(), ArrayData::F64)),
            Request::Image {
                width,
                height,
                pool,
            } => self.image(&pool, (width, height)).map(Reply::Image),
        };
        pump();
        result
    }

    fn activate(&mut self, prog_id: &str) -> DeviceResult<()> {
        let clsid = class_id(prog_id)?;
        // SAFETY: The current thread owns an initialized STA. No aggregation is requested.
        self.device = Some(
            unsafe {
                CoCreateInstance(
                    &raw const clsid,
                    None,
                    CLSCTX_INPROC_SERVER | CLSCTX_LOCAL_SERVER,
                )
            }
            .map_err(|error| com_error(prog_id, error.code(), &error.message()))?,
        );
        pump();
        Ok(())
    }

    fn release_device(&mut self) {
        pump();
        drop(self.device.take());
        drop(self.remote.take());
        self.ids.clear();
        pump();
    }

    fn invoke(
        &mut self,
        name: &str,
        flags: DISPATCH_FLAGS,
        args: Vec<ComValue>,
    ) -> DeviceResult<ComValue> {
        let result = self.invoke_raw(name, flags, args)?;
        decode(&result.0, true).map_err(|mut error| {
            error.message = format!("{name}: {}", error.message);
            error
        })
    }

    fn invoke_raw(
        &mut self,
        name: &str,
        flags: DISPATCH_FLAGS,
        args: Vec<ComValue>,
    ) -> DeviceResult<OwnedVariant> {
        let device = self
            .device
            .as_ref()
            .ok_or_else(DeviceError::not_connected)?;
        let id = if let Some(&id) = self.ids.get(name) {
            id
        } else {
            let id = dispatch_id(device, name)?;
            self.ids.insert(name.to_owned(), id);
            id
        };
        dispatch_invoke(device, id, name, flags, args)
    }

    fn image(&mut self, pool: &FramePool, shape: (u32, u32)) -> DeviceResult<Pixels> {
        let result = self.invoke_raw("ImageArray", DISPATCH_PROPERTYGET, Vec::new())?;
        let mut by_ref = OwnedVariant::default();
        let value = dereference(&result.0, &mut by_ref)?;
        // SAFETY: value is a live, direct VARIANT on the owning STA.
        let inner = unsafe { &*value.Anonymous.Anonymous };
        if inner.vt.0 & VT_ARRAY.0 == 0 {
            return Err(DeviceError::new(
                ErrorKind::Driver,
                "ImageArray returned a non-array value",
            ));
        }
        // SAFETY: The tag requires the parray member of this union. The array belongs to
        // value and remains live until the copy completes.
        unsafe {
            decode_frame(
                inner.Anonymous.parray,
                VARENUM(inner.vt.0 & !VT_ARRAY.0),
                pool,
                shape,
            )
        }
    }

    fn strings(&mut self, name: &str) -> DeviceResult<Vec<String>> {
        let value = self.invoke_raw(name, DISPATCH_PROPERTYGET, Vec::new())?;
        let mut owned = OwnedVariant::default();
        let value = dereference(&value.0, &mut owned)?;
        // SAFETY: value is a live Automation VARIANT with an initialized tag.
        let tag = unsafe { value.Anonymous.Anonymous.vt };
        if matches!(tag, VT_DISPATCH | VT_UNKNOWN) {
            return collection_items(&as_dispatch(value)?, 0, |item| match decode(item, false)? {
                ComValue::Text(value) => Ok(value),
                _ => Err(unexpected_result("string list item type")),
            });
        }
        match decode(value, true)? {
            ComValue::Empty => Ok(Vec::new()),
            ComValue::Array(Array {
                dimensions,
                data: ArrayData::Strings(values),
            }) if dimensions.len() == 1 => Ok(values),
            _ => Err(unexpected_result("string list type")),
        }
    }

    fn tracking_rates(&mut self) -> DeviceResult<Vec<i32>> {
        let rates = self.invoke_raw("TrackingRates", DISPATCH_PROPERTYGET, Vec::new())?;
        collection_items(&as_dispatch(&rates.0)?, 1, |value| {
            match decode(value, false)? {
                ComValue::Short(value) => Ok(i32::from(value)),
                ComValue::Int(value) => Ok(value),
                _ => Err(unexpected_result("TrackingRates item type")),
            }
        })
    }

    /// The minimum and the maximum of every range.
    fn axis_rates(&mut self, axis: i32) -> DeviceResult<Vec<[f64; 2]>> {
        let rates = self.invoke_raw("AxisRates", DISPATCH_METHOD, vec![ComValue::Int(axis)])?;
        collection_items(&as_dispatch(&rates.0)?, 1, |value| {
            let rate = as_dispatch(value)?;
            let get = |member| {
                let value = dispatch_call(&rate, member, DISPATCH_PROPERTYGET, Vec::new())?;
                match decode(&value.0, false)? {
                    ComValue::Float(value) => Ok(value),
                    _ => Err(unexpected_result("AxisRates value type")),
                }
            };
            Ok([get("Minimum")?, get("Maximum")?])
        })
    }
}

fn collection_items<T>(
    collection: &IDispatch,
    first_index: i32,
    read: impl Fn(&VARIANT) -> DeviceResult<T>,
) -> DeviceResult<Vec<T>> {
    let raw_count = dispatch_call(collection, "Count", DISPATCH_PROPERTYGET, Vec::new())?;
    let count = match decode(&raw_count.0, false)? {
        ComValue::Short(count) => i32::from(count),
        ComValue::Int(count) => count,
        _ => return Err(unexpected_result("collection Count type")),
    };
    if !(0..=1000).contains(&count) {
        return Err(unexpected_result("collection Count range"));
    }
    if count == 0 {
        return Ok(Vec::new());
    }
    let enumerator = dispatch_invoke(
        collection,
        DISPID_NEWENUM,
        "_NewEnum",
        DISPATCH_PROPERTYGET | DISPATCH_METHOD,
        Vec::new(),
    );
    match enumerator {
        Ok(enumerator) => {
            let enumerator: IEnumVARIANT = variant_interface(&enumerator.0)?;
            let mut items = Vec::new();
            for _ in 0..count {
                let mut item = OwnedVariant::default();
                let mut fetched = 0;
                // SAFETY: The enumerator and its output buffer are confined to this STA.
                unsafe { enumerator.Next(std::slice::from_mut(&mut item.0), &raw mut fetched) }
                    .ok()
                    .map_err(|error| {
                        com_error(
                            "reading COM collection item",
                            error.code(),
                            &error.message(),
                        )
                    })?;
                if fetched != 1 {
                    return Err(unexpected_result("collection ended before Count"));
                }
                items.push(read(&item.0)?);
            }
            return Ok(items);
        }
        Err(error) if error.kind == ErrorKind::NotSupported => {}
        Err(error) => return Err(error),
    }
    let item_id = match dispatch_id(collection, "Item") {
        Ok(id) => id,
        Err(error) if error.kind == ErrorKind::NotSupported => DISPID_VALUE.cast_signed(),
        Err(error) => return Err(error),
    };
    (first_index..first_index + count)
        .map(|index| {
            let item = dispatch_invoke(
                collection,
                item_id,
                "Item",
                DISPATCH_PROPERTYGET | DISPATCH_METHOD,
                vec![ComValue::Int(index)],
            )?;
            read(&item.0)
        })
        .collect()
}

fn dispatch_id(device: &IDispatch, name: &str) -> DeviceResult<i32> {
    let wide: Vec<u16> = name.encode_utf16().chain([0]).collect();
    let names = [PCWSTR(wide.as_ptr())];
    let mut id = 0;
    // SAFETY: One NUL-terminated name and one writable output slot are provided.
    unsafe {
        device.GetIDsOfNames(
            &GUID::zeroed(),
            names.as_ptr(),
            1,
            LOCALE_USER_DEFAULT,
            &raw mut id,
        )
    }
    .map_err(|error| com_error(name, error.code(), &error.message()))?;
    Ok(id)
}

fn dispatch_call(
    device: &IDispatch,
    name: &str,
    flags: DISPATCH_FLAGS,
    args: Vec<ComValue>,
) -> DeviceResult<OwnedVariant> {
    dispatch_invoke(device, dispatch_id(device, name)?, name, flags, args)
}

fn dispatch_invoke(
    device: &IDispatch,
    id: i32,
    name: &str,
    flags: DISPATCH_FLAGS,
    args: Vec<ComValue>,
) -> DeviceResult<OwnedVariant> {
    let mut encoded = Arguments(Vec::with_capacity(args.len()));
    for value in args.into_iter().rev() {
        encoded.0.push(encode(value)?);
    }
    let mut put = DISPID_PROPERTYPUT;
    let params = DISPPARAMS {
        rgvarg: if encoded.0.is_empty() {
            ptr::null_mut()
        } else {
            encoded.0.as_mut_ptr()
        },
        rgdispidNamedArgs: if flags == DISPATCH_PROPERTYPUT {
            &raw mut put
        } else {
            ptr::null_mut()
        },
        cArgs: u32::try_from(encoded.0.len())
            .map_err(|_| DeviceError::invalid("too many COM arguments"))?,
        cNamedArgs: u32::from(flags == DISPATCH_PROPERTYPUT),
    };
    let mut result = OwnedVariant::default();
    let mut exception = Exception::default();
    // SAFETY: The COM interface is private to this apartment. The parameter, return and
    // exception buffers are valid until Invoke returns. The named argument is PROPERTYPUT.
    unsafe {
        device.Invoke(
            id,
            &GUID::zeroed(),
            LOCALE_USER_DEFAULT,
            flags,
            &raw const params,
            (flags != DISPATCH_PROPERTYPUT).then_some(&raw mut result.0),
            Some(&raw mut exception.0),
            None,
        )
    }
    .map_err(|error| exception.device_error(name, error.code(), &error.message()))?;
    Ok(result)
}

impl Drop for Apartment {
    fn drop(&mut self) {
        self.release_device();
    }
}

pub(crate) fn pump() {
    let mut message = MSG::default();
    // SAFETY: The message storage is valid for all three functions. This worker owns its queue.
    // Bound each batch so recurring timers cannot starve device calls.
    unsafe {
        for _ in 0..64 {
            if !PeekMessageW(&raw mut message, None, 0, 0, PM_REMOVE).as_bool() {
                break;
            }
            if message.message != WM_QUIT {
                let _ = TranslateMessage(&raw const message);
                DispatchMessageW(&raw const message);
            }
        }
    }
}

#[derive(Default)]
struct OwnedVariant(VARIANT);

impl Drop for OwnedVariant {
    fn drop(&mut self) {
        // SAFETY: This is an initialized, uniquely owned VARIANT on its owning STA.
        let _ = unsafe { VariantClear(&raw mut self.0) };
    }
}

struct Arguments(Vec<VARIANT>);

impl Drop for Arguments {
    fn drop(&mut self) {
        // SAFETY: Each value is initialized by encode and uniquely owned by this array.
        for value in &mut self.0 {
            let _ = unsafe { VariantClear(value) };
        }
    }
}

fn encode(value: ComValue) -> DeviceResult<VARIANT> {
    let (vt, data) = match value {
        ComValue::Empty => (VT_EMPTY, VARIANT_0_0_0::default()),
        ComValue::Bool(value) => (
            VT_BOOL,
            VARIANT_0_0_0 {
                boolVal: VARIANT_BOOL(if value { -1 } else { 0 }),
            },
        ),
        ComValue::Short(value) => (VT_I2, VARIANT_0_0_0 { iVal: value }),
        ComValue::Int(value) => (VT_I4, VARIANT_0_0_0 { lVal: value }),
        ComValue::Long(value) => (VT_I8, VARIANT_0_0_0 { llVal: value }),
        ComValue::Unsigned(value) => (VT_UI8, VARIANT_0_0_0 { ullVal: value }),
        ComValue::Float(value) => (VT_R8, VARIANT_0_0_0 { dblVal: value }),
        ComValue::Date(value) => (VT_DATE, VARIANT_0_0_0 { date: value }),
        ComValue::Text(value) => (
            VT_BSTR,
            VARIANT_0_0_0 {
                bstrVal: ManuallyDrop::new(BSTR::from(value)),
            },
        ),
        ComValue::Array(_) => return Err(DeviceError::not_supported("COM array arguments")),
    };
    let mut output = VARIANT::default();
    // SAFETY: The default VARIANT uses the ordinary tag layout, and data matches its new tag.
    let inner = unsafe { &mut *output.Anonymous.Anonymous };
    inner.vt = vt;
    inner.Anonymous = data;
    Ok(output)
}

fn dereference<'a>(value: &'a VARIANT, owned: &'a mut OwnedVariant) -> DeviceResult<&'a VARIANT> {
    // SAFETY: Every Automation VARIANT exposes VARTYPE in the first word, including VT_DECIMAL.
    let vt = unsafe { value.Anonymous.Anonymous.vt };
    if vt.0 & VT_BYREF.0 == 0 {
        return Ok(value);
    }
    // SAFETY: COM supplied an initialized VARIANT. Its referent remains live for this copy.
    unsafe { VariantCopyInd(&raw mut owned.0, value) }
        .map_err(|error| com_error("copying COM value", error.code(), &error.message()))?;
    // SAFETY: VariantCopyInd initialized owned with a valid tag.
    if unsafe { owned.0.Anonymous.Anonymous.vt }.0 & VT_BYREF.0 != 0 {
        Err(DeviceError::new(
            ErrorKind::Driver,
            "COM returned an unresolved by-reference value",
        ))
    } else {
        Ok(&owned.0)
    }
}

fn as_dispatch(value: &VARIANT) -> DeviceResult<IDispatch> {
    variant_interface(value)
}

fn variant_interface<T: Interface>(value: &VARIANT) -> DeviceResult<T> {
    let mut owned = OwnedVariant::default();
    let value = dereference(value, &mut owned)?;
    // SAFETY: The tag determines the correct union member. QueryInterface takes a new
    // COM reference before the VARIANT is released on the owning apartment.
    unsafe {
        let inner = &*value.Anonymous.Anonymous;
        let interface = match inner.vt {
            VT_DISPATCH => inner
                .Anonymous
                .pdispVal
                .as_ref()
                .ok_or_else(|| unexpected_result("null dispatch pointer"))?
                .cast(),
            VT_UNKNOWN => inner
                .Anonymous
                .punkVal
                .as_ref()
                .ok_or_else(|| unexpected_result("null IUnknown pointer"))?
                .cast(),
            _ => return Err(unexpected_result("object type")),
        };
        interface.map_err(|error| {
            com_error(
                "querying collection interface",
                error.code(),
                &error.message(),
            )
        })
    }
}

fn unexpected_result(detail: &str) -> DeviceError {
    DeviceError::new(
        ErrorKind::Driver,
        format!("unexpected COM result: {detail}"),
    )
}

pub(crate) fn decode(value: &VARIANT, allow_array: bool) -> DeviceResult<ComValue> {
    let mut owned = OwnedVariant::default();
    let value = dereference(value, &mut owned)?;
    // SAFETY: Each union member is read only for its matching Automation VARTYPE.
    unsafe {
        let inner = &*value.Anonymous.Anonymous;
        let data = &inner.Anonymous;
        let vt = inner.vt;
        if allow_array && vt.0 & VT_ARRAY.0 != 0 {
            return decode_array(data.parray, VARENUM(vt.0 & !VT_ARRAY.0)).map(ComValue::Array);
        }
        Ok(match vt {
            VT_EMPTY | VT_NULL => ComValue::Empty,
            VT_BOOL => ComValue::Bool(data.boolVal.0 != 0),
            VT_I1 => ComValue::Short(i16::from(data.cVal)),
            VT_I2 => ComValue::Short(data.iVal),
            VT_I4 => ComValue::Int(data.lVal),
            VT_INT => ComValue::Int(data.intVal),
            VT_I8 => ComValue::Long(data.llVal),
            VT_UI1 => ComValue::Unsigned(u64::from(data.bVal)),
            VT_UI2 => ComValue::Unsigned(u64::from(data.uiVal)),
            VT_UI4 => ComValue::Unsigned(u64::from(data.ulVal)),
            VT_UINT => ComValue::Unsigned(u64::from(data.uintVal)),
            VT_UI8 => ComValue::Unsigned(data.ullVal),
            VT_R4 => ComValue::Float(f64::from(data.fltVal)),
            VT_R8 => ComValue::Float(data.dblVal),
            VT_DATE => ComValue::Date(data.date),
            VT_BSTR => ComValue::Text(data.bstrVal.display().to_string()),
            VT_ERROR => {
                return Err(com_error(
                    "COM returned an error value",
                    HRESULT(data.scode),
                    "",
                ));
            }
            _ => {
                return Err(DeviceError::new(
                    ErrorKind::Driver,
                    format!("unsupported COM VARIANT type {}", vt.0),
                ));
            }
        })
    }
}

#[derive(Default)]
struct Exception(EXCEPINFO);

impl Exception {
    fn device_error(&mut self, member: &str, mut code: HRESULT, fallback: &str) -> DeviceError {
        if code == DISP_E_EXCEPTION {
            if let Some(fill) = self.0.pfnDeferredFillIn.take() {
                // SAFETY: Invoke supplied this callback for this EXCEPINFO on the current STA.
                let _ = unsafe { fill(&raw mut self.0) };
            }
            if self.0.scode != 0 {
                code = HRESULT(self.0.scode);
            } else if self.0.wCode != 0 {
                code = HRESULT((0x8004_0000 | u32::from(self.0.wCode)).cast_signed());
            }
        }
        if self.0.bstrDescription.is_empty() {
            com_error(member, code, fallback)
        } else {
            com_error(member, code, &self.0.bstrDescription.display().to_string())
        }
    }
}

impl Drop for Exception {
    fn drop(&mut self) {
        // SAFETY: EXCEPINFO transfers ownership of these BSTRs to Invoke's caller.
        unsafe {
            ManuallyDrop::drop(&mut self.0.bstrSource);
            ManuallyDrop::drop(&mut self.0.bstrDescription);
            ManuallyDrop::drop(&mut self.0.bstrHelpFile);
        }
    }
}

pub(crate) fn com_error(member: &str, code: HRESULT, detail: &str) -> DeviceError {
    let mut error = DeviceError::from(AscomError::new(code.0, format!("{member}: {detail}")));
    match code {
        DISP_E_MEMBERNOTFOUND | DISP_E_UNKNOWNNAME | E_NOTIMPL => {
            error.kind = ErrorKind::NotSupported;
        }
        RPC_E_DISCONNECTED => error.kind = ErrorKind::Disconnected,
        _ => {}
    }
    error
}

#[cfg(test)]
pub(crate) mod mock;
#[cfg(test)]
mod tests;
