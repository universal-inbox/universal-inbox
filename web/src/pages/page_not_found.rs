use dioxus::prelude::*;

#[component]
pub fn PageNotFound(route: Vec<String>) -> Element {
    rsx! {
        div {
            class: "h-full flex justify-center items-center",
            h1 { "Page not found" }
        }
    }
}
