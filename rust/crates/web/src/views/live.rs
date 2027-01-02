mod admin;
mod connection;
mod forms;
mod library;
mod maintenance;
mod mods;
mod overview;
mod retirement;
mod shell;
mod telemetry;
mod worlds;

use super::{Brand, Page, Route, navigation};
use crate::components::{Icon, Metric};
use crate::i18n::tr;
use crate::viewmodels::live::{LiveVm, Notice, Refresh, Screen};
use leptos::prelude::*;
use serde_json::{Value, json};

fn text(data: &Value, key: &str) -> String {
    data[key].as_str().unwrap_or_default().to_owned()
}

fn metric(data: &Value, key: &str) -> String {
    data[key]
        .as_number()
        .map_or_else(|| "—".into(), ToString::to_string)
}

fn details(page: Page, data: &Value, status: &Value) -> impl IntoView + use<> {
    if status["telemetry"]["schema"] == 1 {
        return telemetry::report(page, &status["telemetry"], data, None);
    }
    if status["saved_report"]["schema"] == 1 {
        let saved = &status["saved_report"];
        let age = status["sampled_ms"].as_u64().unwrap_or_default() / 1000;
        let age = age.saturating_sub(saved["saved_at"].as_u64().unwrap_or_default());
        return telemetry::report(page, saved, data, Some(age));
    }
    let empty = match &status["save_reader"] {
        v if v == "loading" => tr("Reading the latest save…"),
        v if v == "unavailable" => {
            tr("Could not verify the latest save report. Retrying automatically.")
        }
        _ => tr("No telemetry for this report. Waiting for a fresh game snapshot."),
    };
    view! {<section class="panel"><h2>{page.label()}</h2><p>{empty}</p></section>}.into_any()
}

fn reports(vm: LiveVm, route: ReadSignal<Route>) -> impl IntoView {
    view! {<div class="panels reports">{move ||{
        let page=route.get().page;
        if page==Page::Mods && vm.snapshot.with_untracked(|d|d["worlds"].is_object()){
            mods::manager(vm,None).into_any()
        }else if matches!(page,Page::Mods|Page::Saves){
            library::page(vm,page).into_any()
        }else if page==Page::Overview {
            view!{
                {overview::heading(vm)}
                {move ||vm.snapshot.with(connection::panel)}
                {move || vm.snapshot.with(|data|vm.status.with(|status|overview::page(vm,data,status)))}
                {overview::server_details(vm)}
            }.into_any()
        }else{
            (move || vm.snapshot.with(|data|vm.status.with(|status|details(page,data,status)))).into_any()
        }
    }}</div>}
}

fn signed_in(vm: LiveVm, route: ReadSignal<Route>, role: &str) -> impl IntoView + use<> {
    let elevated = matches!(role, "admin" | "owner");
    view! {
        {move ||match vm.screen.get(){
            Screen::Users if elevated=>view!{<div class="panels">{move ||if vm.panel.get().is_null(){
                view!{<p>{move ||tr("Loading accounts…")}</p>}.into_any()
            }else{admin::users(vm).into_any()}}</div>}.into_any(),
            Screen::NewServer|Screen::MapDesigner=>worlds::designer(vm).into_any(),
            Screen::SwitchWorld=>worlds::switch(vm).into_any(),
            Screen::Help=>maintenance::help(elevated,vm.status.with_untracked(|s|s["source"]=="host")).into_any(),
            Screen::Maintenance if elevated=>maintenance::screen(vm).into_any(),
            Screen::ManageServer if elevated=>retirement::screen(vm).into_any(),
            Screen::Dashboard | Screen::Users | Screen::ManageServer | Screen::Maintenance=>reports(vm,route).into_any(),
            Screen::Request=>view!{<div class="panels">{move ||forms::request(vm)}</div>}.into_any(),
            Screen::Password=>view!{<div class="panels"><section class="panel">
                <h2>{move ||tr("Change password")}</h2>
                <forms::Form vm=vm action="password" label="Change password">
                    {forms::password("current_password","Your password")}{forms::credentials(false)}
                </forms::Form>
            </section></div>}.into_any()
        }}
    }
}

pub fn dashboard() -> impl IntoView {
    let vm = LiveVm::new();
    crate::i18n::install(vm.language);
    let route = Route::observe();
    // Remount forms even when a new session has the same role and username.
    // Catalog and interface updates within one session keep existing drafts.
    let identity = Memo::new(move |_| {
        vm.snapshot.with(|v| {
            (!v.is_null()).then(|| {
                (
                    text(v, "instance"),
                    text(v, "session_id"),
                    text(v, "user"),
                    text(v, "role"),
                )
            })
        })
    });
    view! {
        <div class="live">
            <header><Brand/>
            {move ||identity.get().is_none().then(||shell::languages(vm,&Value::Null))}
            {if vm.viewer_only {
                shell::viewer_header(vm).into_any()
            }else{
                (move ||identity.get().map(|(_,_,_,role)|vm.snapshot.with(|data|shell::account(vm,data,matches!(role.as_str(),"admin"|"owner"))))).into_any()
            }}
            </header>
            {move ||{
                let current=identity.get();
                let elevated=current.as_ref().is_some_and(|(_,_,_,role)|matches!(role.as_str(),"admin"|"owner"));
                shell::toolbar(vm,route,current.is_some(),elevated)
            }}
            <main>{move ||match identity.get(){
                Some((_,_,_,role))=>signed_in(vm,route,&role).into_any(),
                None if vm.removed.with(|s|s["deleted_server"]==true)=>retirement::done(vm).into_any(),
                None if vm.unavailable() && vm.just_created.get()=>view!{
                    <section class="empty" role="status">
                        <h2>{move ||tr("Server created")}</h2>
                        <p>{move ||tr("The new server is stopped and private. VPN access requires approval on the server PC.")}</p>
                        <p>{move ||tr("On that PC, open the local dashboard, select the new server and sign in with its owner account. Enable sharing under ")}<strong>{move ||tr("Users & access")}</strong>"."</p>
                    </section>
                }.into_any(),
                None if vm.unavailable()=>view!{<section class="empty"><h2>{move ||tr("Server unavailable")}</h2><p>{move ||tr("Check your access or choose another server.")}</p></section>}.into_any(),
                None if vm.viewer_only=>view!{<p class="empty">{move ||if vm.notice.with(Notice::is_empty){tr("Opening read-only dashboard…")}else{tr("Check your VPN connection and reload the page.")}}</p>}.into_any(),
                None=>view!{<div class="panels">{move ||if vm.refresh.get()==Refresh::Idle {
                    forms::login(vm).into_any()
                } else {
                    view!{<p>{move ||tr("Checking session…")}</p>}.into_any()
                }}</div>}.into_any()
            }}</main>
            {move ||identity.get().is_some().then(||vm.snapshot.with(|data|shell::footer(vm,data)))}
        </div>
    }
}
