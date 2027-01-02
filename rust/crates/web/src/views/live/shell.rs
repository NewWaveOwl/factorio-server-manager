use super::*;

fn game_button(
    vm: LiveVm,
    op: &'static str,
    label: &'static str,
    icon: &'static str,
) -> impl IntoView {
    let disabled = move || {
        vm.busy.get()
            || vm.status.with(|s| {
                !s["pending"].is_null()
                    || !matches!(
                        (op, s["state"].as_str()),
                        ("start", Some("stopped" | "failed"))
                            | ("retry", Some("starting"))
                            | (
                                "save" | "backup" | "restart" | "stop",
                                Some("running" | "starting")
                            )
                    )
            })
    };
    let submit = move |_| {
        let session = vm.snapshot.with_untracked(|v| v["session_id"].clone());
        let revision = vm.status.with_untracked(|v| v["revision"].clone());
        vm.submit(
            "control",
            json!({"operation":op,"session_id":session,"revision":revision}),
        );
    };
    view! { <button class="action" data-op=op aria-label=label title=label disabled=disabled on:click=submit><Icon name=icon/></button> }
}

fn controls(vm: LiveVm) -> impl IntoView {
    let retry = Memo::new(move |_| {
        vm.status
            .with(|s| s["state"] == "starting" && s["pending"].is_null())
    });
    view! {
        <div class="commands" role="group" aria-label=move ||tr("Game controls")>
            {move || if retry.get() {
                game_button(vm, "retry", tr("Retry connection"), "NetworkWired")
            } else {
                game_button(vm, "start", tr("Start"), "Play")
            }}
            {game_button(vm, "save", tr("Save"), "FloppyDisk")}
            {game_button(vm, "backup", tr("Back up"), "FileZipper1")}
            {game_button(vm, "restart", tr("Save & restart"), "ArrowsRotate")}
            {game_button(vm, "stop", tr("Save & stop"), "Stop")}

        </div>
    }
}

fn label(vm: LiveVm, data: &Value, key: &str, fallback: &str) -> String {
    data["languages"][vm.language.get()]["labels"][key]
        .as_str()
        .unwrap_or(fallback)
        .to_owned()
}

pub(super) fn viewer_header(vm: LiveVm) -> impl IntoView {
    let link = move || {
        if vm.refresh.get() != Refresh::Idle || vm.snapshot.with(Value::is_null) {
            return None;
        }
        let id = vm.instance.get();
        vm.list.with(|list| {
            let row = list["servers"].as_array()?.iter().find(|s| s["id"]==id)?;
            let trusted = row["trusted_link"].is_string();
            let secure = row["admin_link"].as_str().filter(|s|s.starts_with("https://")).map(String::from);
            Some(view!{
                {trusted.then(||view!{
                    <a class="action" href=format!("/admin#server/{id}") rel="noreferrer">
                        <Icon name="ShieldHalved"/>{move ||tr("Admin sign in (HTTP)")}
                    </a>
                })}
                {secure.map(|href|view!{
                    <a class="action" href=href rel="noreferrer" title=move ||tr("Verify the server certificate before signing in.")>
                        <Icon name="ShieldHalved"/>{move ||tr("Admin sign in (HTTPS)")}
                    </a>
                })}
            })
        })
    };
    view! { <div class="account"><span>{move ||tr("VPN viewer · Read only")}</span>{link}</div> }
}

pub(super) fn account(vm: LiveVm, data: &Value, elevated: bool) -> impl IntoView + use<> {
    let guest = text(data, "user").is_empty();
    let interfaces = data["interfaces"].as_array().cloned().unwrap_or_default();
    let label = |key: &str, fallback: &str| label(vm, data, key, fallback);
    view! {
        <div class="account">
            {crate::services::backend::trusted_vpn().then(||view!{<span class="vpn-warning">{move ||tr("Trusted VPN · HTTP")}</span>})}
            {(!interfaces.is_empty()).then(||view!{
                <div class="monitor"><Icon name="NetworkWired"/><select aria-label=move ||tr("Monitor interface locally") on:change=move |ev|vm.monitor.set(event_target_value(&ev))>
                    <option value="">{move ||tr("VPN monitor")}</option>
                    {interfaces.into_iter().map(|item|{
                        let label=format!("{} · {} · {}",text(&item,"name"),text(&item,"address"),if item["up"]==true{tr("Up")}else{tr("Down")});
                        view!{<option selected=vm.monitor.get_untracked()==label value=label.clone()>{label.clone()}</option>}
                    }).collect_view()}
                </select></div>
            })}

            <button class="action" popovertarget="settings" disabled=move ||vm.busy.get()><Icon name="Gear"/>{move ||tr("Settings")}</button>
            <div id="settings" popover="auto">
                <button class="action" popovertarget="settings" popovertargetaction="hide" disabled=move ||vm.busy.get() on:click=move |_|vm.show(Screen::Help)>{label("help",tr("Help"))}</button>
                {(!guest).then(||view!{<button class="action" popovertarget="settings" popovertargetaction="hide" disabled=move ||vm.busy.get() on:click=move |_|vm.show(Screen::Password)>{label("password",tr("Password"))}</button>})}
                {elevated.then(||view!{<button class="action" popovertarget="settings" popovertargetaction="hide" disabled=move ||vm.busy.get() on:click=move |_|{
                    vm.show(Screen::Maintenance);vm.submit("diagnostics",json!({}));
                }>{label("maintenance",tr("Maintenance"))}</button>})}
                {(data["role"]=="owner" && data["worlds"]["primary"]==false).then(||view!{
                    <button class="action" popovertarget="settings" popovertargetaction="hide" disabled=move ||vm.busy.get() on:click=move |_|vm.show(Screen::ManageServer)>{move ||tr("Server management")}</button>
                })}
            </div>
            {elevated.then(||view!{<button class="action" disabled=move ||vm.busy.get() on:click=move |_|{
                vm.show(Screen::Users);vm.submit("admin",json!({}));
            }><Icon name="ShieldHalved"/>{label("users",tr("Users & access"))}</button>})}
            {guest.then(||view!{<button class="action" disabled=move ||vm.busy.get() on:click=move |_|vm.show(Screen::Request)>{move ||tr("Request admin access")}</button>})}
            <button class="action dark" disabled=move ||vm.busy.get() on:click=move |_|vm.submit("logout",json!({}))><Icon name="RightFromBracket"/>{label("logout",tr("Sign out"))}</button>
        </div>
    }
}

fn server_label(name: &str) -> String {
    if let Some(number) = name
        .strip_prefix("Server ")
        .filter(|n| n.parse::<usize>().is_ok())
    {
        format!("{} {number}", tr("Server"))
    } else {
        name.into()
    }
}

fn notice(value: &Notice) -> String {
    match value {
        Notice::Text(key) => tr(key).to_owned(),
        Notice::Created { name, seed } => {
            let seed = seed
                .map(|s| localized!(" Seed {s}.", " Ключ {s}.", " 种子 {s}。"))
                .unwrap_or_default();
            localized!(
                "Created {name}.{seed} Select it to switch worlds.",
                "Создано сохранение {name}.{seed} Выберите его для смены мира.",
                "已创建 {name}。{seed} 选择该存档即可切换世界。"
            )
        }
    }
}

fn outcome(value: &str) -> String {
    if let Some(name) = value.strip_prefix("Selected · ") {
        format!("{} · {name}", tr("Selected"))
    } else if let Some(op) = value.strip_prefix("Completed · ") {
        format!("{} · {}", tr("Completed"), tr(op))
    } else if let Some(op) = value
        .strip_prefix("Failed · ")
        .and_then(|s| s.strip_suffix(". Check the game and storage before retrying."))
    {
        let op = tr(op);
        localized!(
            "Failed · {op}. Check the game and storage before retrying.",
            "Ошибка · {op}. Проверьте игру и хранилище перед повтором.",
            "失败 · {op}。请先检查游戏和存储再重试。"
        )
    } else {
        tr(value).to_owned()
    }
}

pub(super) fn result(s: &Value) -> String {
    match s["pending"].as_str() {
        Some("discover") => tr("Reading map settings…").into(),
        Some(op) => {
            let op = tr(op);
            localized!("In progress · {op}", "Выполняется · {op}", "进行中 · {op}")
        }
        None => outcome(&text(s, "result")),
    }
}

pub(super) fn toolbar(
    vm: LiveVm,
    route: ReadSignal<Route>,
    signed: bool,
    elevated: bool,
) -> impl IntoView {
    let hosted = Memo::new(move |_| {
        elevated
            && vm
                .status
                .with(|s| s["source"] == "host" && s["recovery_required"] != true)
    });
    view! {
        <div class="toolbar">
            <div class="server-picker"><Icon name="Server"/>
                <select aria-label=move ||tr("Server") disabled=move ||vm.busy.get()
                    on:change=move |ev|{
                        let id=event_target_value(&ev);
                        if id=="create-server"{
                            event_target::<web_sys::HtmlSelectElement>(&ev).set_value(&vm.instance.get_untracked());
                            vm.design(true)
                        }else{vm.select(id)}
                    }>
                    {move ||vm.unavailable().then(||view!{<option disabled selected value="">{move ||tr("Choose a server")}</option>})}
                    {move ||vm.list.get()["servers"].as_array().into_iter().flatten().map(|s|{
                        let id=text(s,"id");
                        view!{<option value=id.clone() selected=vm.instance.get()==id>{server_label(&text(s,"label"))}</option>}
                    }).collect_view()}
                    {move ||vm.snapshot.with(|d|(d["worlds"]["primary"]==true).then(||view!{
                        <option value="create-server">{move ||tr("+ Create server")}</option>
                    }))}
                </select>

                <Icon name="ChevronDown1"/>
            </div>
            {signed.then(||view!{
                <span class="status" class:running=move ||vm.status.with(|s|s["state"]=="running")>
                    {move ||vm.status.with(|s|tr(&text(s,"state")).to_owned())}
                </span>
                {move ||if vm.screen.get()==Screen::Dashboard {
                    navigation(route, Some(vm.instance.get_untracked())).into_any()
                }else{
                    view!{<button class="action" disabled=move ||vm.busy.get() on:click=move |_|vm.show(Screen::Dashboard)>
                        {move ||vm.snapshot.with(|d|label(vm,d,"dashboard",tr("Dashboard")))}
                    </button>}.into_any()
                }}
                {move ||hosted.get().then(||controls(vm))}
            })}
        </div>
        <div class="notice" role="status">{move ||match vm.refresh.get(){
            Refresh::Retrying=>tr("Stale · Retrying in 5s").to_owned(),
            Refresh::Fetching=>tr("Refreshing…").to_owned(),
            Refresh::Idle=>vm.notice.with(notice),
        }}</div>
        {move ||vm.status.with(|s|(s["recovery_required"]==true).then(||view!{
            <div class="notice" role="alert">{move ||tr("Server unavailable. An administrator must check its files and process ownership before restarting the manager.")}</div>
        }))}
        {move ||vm.snapshot.with(|s|s["storage_errors"].as_array().into_iter().flatten()
            .filter_map(Value::as_str).map(|area|view!{
                <div class="notice" role="alert">{let area=tr(area);localized!("Cannot list {area}. Check storage and refresh. Game controls remain available.","Не удалось получить список ({area}). Проверьте хранилище и обновите страницу. Управление игрой доступно.","无法列出{area}。请检查存储并刷新页面。游戏控制仍然可用。")}</div>
            }).collect_view())}
        {move ||(hosted.get() && (vm.screen.get()!=Screen::Dashboard || route.get().page!=Page::Overview)).then(||view!{
            <div class="notice" role="status">{move ||vm.status.with(result)}</div>
        })}
    }
}

pub(super) fn footer(vm: LiveVm, data: &Value) -> impl IntoView + use<> {
    let server = &data["server"];
    view! {
        <footer class="tools">
            <Icon name="Server1"/>
            <strong>{format!("{} · {}",text(server,"name"),text(server,"version"))}</strong>
            {server["mods"].as_object().map(|mods|view!{<span>{if mods.len()==1{localized!("1 mod","Модов · 1","模组 · 1")}else{localized!("{} mods","Модов · {}","模组 · {}",mods.len())}}</span>})}
            <span>{tr(&text(data,"role")).to_owned()}</span>
            <small class="sample">{move ||vm.list.with(|list| match list["mode"].as_str(){
                Some("production")=>tr("PRODUCTION"),
                Some("rehearsal")=>tr("REHEARSAL"),
                Some("preview")=>tr("ISOLATED PREVIEW"),
                _=>tr("MANAGER")
            })}</small>
            {languages(vm,data)}

            <button class="action dark" aria-disabled=move ||(vm.refresh.get()!=Refresh::Idle).to_string()
                on:click=move |_|vm.refresh_now()><Icon name="ArrowsRotate"/>{move ||tr("Refresh")}</button>
        </footer>
    }
}

pub(super) fn languages(vm: LiveVm, data: &Value) -> impl IntoView + use<> {
    let selected = vm.language.get();
    let extra = data["languages"].as_object().into_iter().flatten()
        .filter(|(code,_)| !crate::i18n::builtin(code))
        .map(|(code,dict)|view!{<option selected=code==&selected value=code.clone()>{text(dict,"name")}</option>})
        .collect_view();
    view! {
        <select class="language" aria-label=move ||tr("Language") on:change=move |ev| vm.language.set(event_target_value(&ev))>
            {crate::i18n::LANGUAGES.into_iter().map(|(code,name)|view!{
                <option selected=code==selected value=code>{name}</option>
            }).collect_view()}
            {extra}
        </select>
    }
}
