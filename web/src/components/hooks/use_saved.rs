use std::str::FromStr;

use leptos::prelude::*;
use web_sys::Storage;

use crate::widgets::Options;

fn storage() -> Option<Storage> {
    window().local_storage().ok().flatten()
}

fn read<T: FromStr>(key: &str) -> Option<T> {
    storage()?.get_item(key).ok().flatten()?.parse().ok()
}

fn write(key: &str, value: &str) {
    if let Some(storage) = storage() {
        let _ = storage.set_item(key, value);
    }
}

fn known_or_first(saved: Option<String>, options: Options) -> String {
    saved
        .filter(|saved| options.iter().any(|(key, _)| key == saved))
        .unwrap_or_else(|| options[0].0.to_owned())
}

pub fn use_saved_choice(key: &'static str, options: Options) -> (Signal<String>, Callback<String>) {
    let value = RwSignal::new(known_or_first(read(key), options));
    let update = Callback::new(move |picked: String| {
        write(key, &picked);
        value.set(picked);
    });
    (value.into(), update)
}

pub fn use_saved_flag(key: &'static str, default: bool) -> RwSignal<bool> {
    let value = RwSignal::new(read(key).unwrap_or(default));
    Effect::watch(move || value.get(), move |on, _, _| write(key, &on.to_string()), false);
    value
}

#[cfg(test)]
mod tests {
    use super::*;

    const SORTS: Options = &[("newest", "Newest"), ("oldest", "Oldest")];

    #[test]
    fn saved_choice_is_kept_only_while_it_is_still_offered() {
        assert_eq!(known_or_first(Some("oldest".into()), SORTS), "oldest");
        assert_eq!(known_or_first(Some("removed".into()), SORTS), "newest");
        assert_eq!(known_or_first(None, SORTS), "newest");
    }
}
