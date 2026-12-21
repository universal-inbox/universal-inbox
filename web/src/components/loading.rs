use dioxus::prelude::*;

use crate::components::spinner::Spinner;

#[component]
pub fn Loading(label: ReadSignal<String>) -> Element {
    rsx! {
        div {
            class: "h-full flex justify-center items-center overflow-hidden",

            Spinner {}
            "{label()}"
        }
    }
}
