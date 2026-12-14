use icons::{Copy, Eye, KeyRound, Trash2};
use leptos::ev::SubmitEvent;
use leptos::prelude::*;
use leptos::task::spawn_local;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::api;
use crate::id::Id;
use crate::components::hooks::use_saved::use_saved_choice;
use crate::components::ui::button::{Button, ButtonSize, ButtonVariant};
use crate::components::ui::card::{Card, CardContent, CardHeader, CardTitle};
use crate::components::ui::input::{Input, InputType};
use crate::components::ui::label::Label;
use crate::widgets::{Options, PageHeader, PinGate, SearchBox, SortSelect, Toolbar, Ui, copy, has, use_ui};

const SORTS: Options = &[("name", "Name A-Z"), ("newest", "Newest"), ("oldest", "Oldest")];

#[derive(Clone, Deserialize)]
struct Item {
    id: Id,
    name: String,
    note: String,
    created: i64,
}

fn arrange(mut list: Vec<Item>, q: &str, sort: &str) -> Vec<Item> {
    list.retain(|i| has(&i.name, q) || has(&i.note, q));
    match sort {
        "newest" => list.sort_by_key(|i| std::cmp::Reverse(i.created)),
        "oldest" => list.sort_by_key(|i| i.created),
        _ => list.sort_by_key(|i| i.name.to_lowercase()),
    }
    list
}

#[component]
pub fn Vault() -> impl IntoView {
    view! {
        <PinGate>
            <VaultInner />
        </PinGate>
    }
}

#[component]
fn VaultInner() -> impl IntoView {
    let ui = use_ui();
    let items = LocalResource::new(move || async move { ui.run(api::get::<Vec<Item>>("/api/vault")).await.unwrap_or_default() });
    let name = RwSignal::new(String::new());
    let value = RwSignal::new(String::new());
    let note = RwSignal::new(String::new());
    let submit = move |ev: SubmitEvent| {
        ev.prevent_default();
        spawn_local(async move {
            let body = json!({ "name": name.get_untracked(), "value": value.get_untracked(), "note": note.get_untracked() });
            if ui.run(api::post::<Value>("/api/vault", &body)).await.is_some() {
                [name, value, note].iter().for_each(|s| s.set(String::new()));
                items.refetch();
            }
        });
    };
    let reload = Callback::new(move |_| items.refetch());
    let q = RwSignal::new(String::new());
    let (sort, set_sort) = use_saved_choice("vault.sort", SORTS);
    let rows = move || arrange(items.get().unwrap_or_default(), &q.get(), &sort.get());

    view! {
        <div class="flex flex-col gap-6 mx-auto max-w-4xl page-enter">
            <PageHeader title="Vault" description="API keys and secrets, encrypted at rest." />
            <Card>
                <CardHeader>
                    <CardTitle>"Store a secret"</CardTitle>
                </CardHeader>
                <CardContent>
                    <form class="grid grid-cols-1 gap-3 sm:grid-cols-3" on:submit=submit>
                        <div class="flex flex-col gap-2">
                            <Label>"Name"</Label>
                            <Input bind_value=name placeholder="OpenAI API key" required=true />
                        </div>
                        <div class="flex flex-col gap-2">
                            <Label>"Value"</Label>
                            <Input r#type=InputType::Password bind_value=value autocomplete="off" required=true />
                        </div>
                        <div class="flex flex-col gap-2">
                            <Label>"Note"</Label>
                            <Input bind_value=note />
                        </div>
                        <Button class="sm:col-span-3 sm:justify-self-end">"Save"</Button>
                    </form>
                </CardContent>
            </Card>
            <Toolbar>
                <SearchBox value=q placeholder="Search secrets  /" />
                <SortSelect options=SORTS value=sort on_change=set_sort />
            </Toolbar>
            <Card class="overflow-hidden gap-0 py-0 divide-y">
                {move || rows().into_iter().map(|i| view! { <VaultRow item=i reload /> }).collect_view()}
            </Card>
        </div>
    }
}

async fn reveal(ui: Ui, id: Id) -> Option<String> {
    let v = ui.run(api::get::<Value>(&format!("/api/vault/{id}"))).await?;
    v["value"].as_str().map(str::to_owned)
}

#[component]
fn VaultRow(item: Item, reload: Callback<()>) -> impl IntoView {
    let ui = use_ui();
    let id = item.id;
    let shown = RwSignal::new(None::<String>);
    let toggle = move |_| {
        if shown.get_untracked().is_some() {
            shown.set(None);
            return;
        }
        spawn_local(async move { shown.set(reveal(ui, id).await) });
    };
    let copy_value = move |_| {
        spawn_local(async move {
            if let Some(v) = reveal(ui, id).await {
                copy(ui, &v);
            }
        })
    };
    let remove = move |_| {
        ui.confirm_delete("This secret will be deleted permanently.", move || {
            spawn_local(async move {
                if ui.run(api::del(&format!("/api/vault/{id}"))).await.is_some() {
                    reload.run(());
                }
            });
        });
    };

    view! {
        <div class="flex gap-3 items-center py-3 px-4 transition-colors hover:bg-muted/50">
            <div class="flex justify-center items-center rounded-lg size-9 bg-muted shrink-0">
                <KeyRound class="size-4 text-muted-foreground" />
            </div>
            <div class="flex flex-col flex-1 min-w-0">
                <span class="font-medium">{item.name}</span>
                <span class="text-xs text-muted-foreground">{item.note}</span>
                <code class="font-mono text-sm break-all">{move || shown.get().unwrap_or_else(|| "************".into())}</code>
            </div>
            <Button variant=ButtonVariant::Ghost size=ButtonSize::IconSm attr:title="Show" on:click=toggle>
                <Eye />
            </Button>
            <Button variant=ButtonVariant::Ghost size=ButtonSize::IconSm attr:title="Copy" on:click=copy_value>
                <Copy />
            </Button>
            <Button variant=ButtonVariant::Ghost size=ButtonSize::IconSm attr:title="Delete" on:click=remove>
                <Trash2 />
            </Button>
        </div>
    }
}
