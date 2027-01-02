use super::*;

pub(super) fn done(vm: LiveVm) -> impl IntoView {
    view! {<section class="empty" role="status">
        <h2>{move ||tr("Server deleted")}</h2>
        <p>{move ||vm.removed.with(|result|if result["cleanup_pending"]==true{
            tr("Storage cleanup incomplete. Check the retired folder on the server PC.")
        }else if result["kept_backups"]==true {
            tr("Backups kept on the server PC.")
        }else{tr("Server files and backups removed.")})}</p>
        <p>{move ||tr("Choose another server to continue.")}</p>
    </section>}
}

pub(super) fn screen(vm: LiveVm) -> impl IntoView {
    let keep = RwSignal::new(true);
    let stopped = move || {
        vm.status
            .with(|s| s["state"] == "stopped" && s["pending"].is_null())
    };
    let name = vm.snapshot.with_untracked(|s| text(&s["server"], "name"));
    view! {<div class="panels"><section class="panel retirement">
        <h2>{move ||tr("Server management")}</h2>
        <h3>{name}</h3>
        <strong>{move ||tr("Danger zone")}</strong>
        <p>{move ||tr("Deleting a server permanently removes its worlds, mods, settings and accounts.")}</p>
        {move ||(!stopped()).then_some(tr("Save and stop this server before deletion."))}
        {move ||{
            let plan=vm.panel.get();
            if !plan["review_server"].is_string(){
                return view!{<div>
                    <label><input type="checkbox" disabled=move ||vm.busy.get() prop:checked=move ||keep.get() on:change=move|e|keep.set(event_target_checked(&e))/>{move ||tr("Keep backups")}</label>
                    <button class="action" disabled=move ||vm.busy.get()||!stopped() on:click=move |_|vm.world("review-server",json!({"keep_backups":keep.get_untracked()}))>{move ||tr("Review deletion")}</button>
                </div>}.into_any();
            }
            let name=text(&plan,"name");
            let expected=name.clone();
            let typed=RwSignal::new(String::new());
            let bytes=library::mib(plan["bytes"].as_u64().unwrap_or_default());
            let retained=plan["keep_backups"]==true;
            let folder=format!("servers/retained-{}",vm.instance.get_untracked());
            view!{<div>
                <p>{move ||localized!("Estimated space freed · {bytes} MiB","Освободится примерно {bytes} МиБ","预计释放空间 · {bytes} MiB")}</p>
                {if retained{view!{<p>{move ||tr("Backups will stay on the server PC in ")}<code>{folder}</code></p>}.into_any()}else{
                    view!{<p>{move ||tr("All backups will also be permanently deleted.")}</p>}.into_any()
                }}
                <label>{move ||tr("Type the exact server name to confirm")}<b>{name}</b>
                    <input autocomplete="off" disabled=move ||vm.busy.get() on:input=move|e|typed.set(event_target_value(&e))/>
                </label>
                <button class="action" disabled=move ||vm.busy.get() on:click=move |_|vm.panel.set(Value::Null)>{move ||tr("Cancel")}</button>
                <button class="action archive-delete" disabled=move ||vm.busy.get()||!stopped()||typed.get()!=expected
                    on:click=move |_|vm.world("delete-server",json!({"keep_backups":retained,"confirm_name":typed.get_untracked(),"review_server":plan["review_server"]}))>{move ||tr("Delete server")}</button>
            </div>}.into_any()
        }}
    </section></div>}
}
