// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! HTTP route handlers.
mod access;
mod alpaca;
mod autofocus;
pub mod aux_devices;
pub mod camera;
mod catalog;
pub mod client_data;
mod coordination;
pub mod devices;
mod diagnostics;
pub mod events;
mod files;
pub mod filterwheel;
mod flats;
pub mod focuser;
mod framing;
pub(crate) mod guider;
mod guider_advanced;
pub mod images;
pub mod imaging;
pub mod indi;
pub mod instances;
mod jobs;
mod landscapes;
mod livestack;
mod mcp_server;
pub mod mount;
pub(crate) mod mount_tilt;
mod night;
mod nina_import;
mod notifications;
mod observatory;
mod pairing;
mod phd2;
mod planetarium;
mod platesolve;
pub mod platform;
pub mod plugins;
pub(crate) mod polar;
pub(crate) mod polar_adjuster;
pub mod profiles;
pub mod prompts;
pub mod scheduler;
pub(crate) mod sequence;
pub mod site;
mod solar_system;
mod surveys;
mod sync;
pub mod system;
mod update;
mod usb;
mod web_interface;

use ferrosky_app::CoreHandle;
use utoipa::OpenApi;

use crate::server::RouteTable;

pub(crate) fn table() -> RouteTable<CoreHandle> {
    system::routes()
        .merge(diagnostics::routes())
        .merge(access::routes())
        .merge(pairing::routes())
        .merge(jobs::routes())
        .merge(prompts::routes())
        .merge(profiles::routes())
        .merge(camera::routes())
        .merge(catalog::routes())
        .merge(imaging::routes())
        .merge(indi::routes())
        .merge(images::routes())
        .merge(events::routes())
        .merge(files::routes())
        .merge(devices::routes())
        .merge(usb::routes())
        .merge(alpaca::routes())
        .merge(mount::routes())
        .merge(mount_tilt::routes())
        .merge(night::routes())
        .merge(nina_import::routes())
        .merge(solar_system::routes())
        .merge(platesolve::routes())
        .merge(landscapes::routes())
        .merge(surveys::routes())
        .merge(framing::routes())
        .merge(focuser::routes())
        .merge(filterwheel::routes())
        .merge(client_data::routes())
        .merge(site::routes())
        .merge(platform::routes())
        .merge(mcp_server::routes())
        .merge(web_interface::routes())
        .merge(instances::routes())
        .merge(update::routes())
        .merge(aux_devices::routes())
        .merge(guider::routes())
        .merge(guider_advanced::routes())
        .merge(phd2::routes())
        .merge(polar::routes())
        .merge(polar_adjuster::routes())
        .merge(sequence::routes())
        .merge(autofocus::routes())
        .merge(flats::routes())
        .merge(coordination::routes())
        .merge(scheduler::routes())
        .merge(notifications::routes())
        .merge(sync::routes())
        .merge(planetarium::routes())
        .merge(livestack::routes())
        .merge(observatory::routes())
        .merge(plugins::routes())
}

pub(crate) fn documents() -> impl IntoIterator<Item = utoipa::openapi::OpenApi> {
    vec![
        system::Doc::openapi(),
        diagnostics::Doc::openapi(),
        access::Doc::openapi(),
        pairing::Doc::openapi(),
        jobs::Doc::openapi(),
        prompts::Doc::openapi(),
        profiles::Doc::openapi(),
        camera::Doc::openapi(),
        catalog::Doc::openapi(),
        imaging::Doc::openapi(),
        indi::Doc::openapi(),
        images::Doc::openapi(),
        events::Doc::openapi(),
        files::Doc::openapi(),
        devices::Doc::openapi(),
        usb::Doc::openapi(),
        alpaca::Doc::openapi(),
        mount::Doc::openapi(),
        mount_tilt::Doc::openapi(),
        night::Doc::openapi(),
        nina_import::Doc::openapi(),
        solar_system::Doc::openapi(),
        platesolve::Doc::openapi(),
        landscapes::Doc::openapi(),
        surveys::Doc::openapi(),
        framing::Doc::openapi(),
        focuser::Doc::openapi(),
        filterwheel::Doc::openapi(),
        client_data::Doc::openapi(),
        site::Doc::openapi(),
        platform::Doc::openapi(),
        mcp_server::Doc::openapi(),
        web_interface::Doc::openapi(),
        instances::Doc::openapi(),
        update::Doc::openapi(),
        aux_devices::Doc::openapi(),
        guider::Doc::openapi(),
        guider_advanced::Doc::openapi(),
        phd2::Doc::openapi(),
        polar::Doc::openapi(),
        polar_adjuster::Doc::openapi(),
        sequence::Doc::openapi(),
        autofocus::Doc::openapi(),
        flats::Doc::openapi(),
        coordination::Doc::openapi(),
        scheduler::Doc::openapi(),
        notifications::Doc::openapi(),
        sync::Doc::openapi(),
        planetarium::Doc::openapi(),
        livestack::Doc::openapi(),
        observatory::Doc::openapi(),
        plugins::Doc::openapi(),
    ]
}
