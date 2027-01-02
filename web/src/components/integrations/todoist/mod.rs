pub mod config;
pub mod icons;
pub mod list_item;
pub mod notification_list_item;
pub mod preview;
pub mod task_list_item;

use universal_inbox::third_party::integrations::todoist::TodoistLabel;

use crate::components::Tag;

impl From<TodoistLabel> for Tag {
    fn from(label: TodoistLabel) -> Self {
        Tag::Colored {
            name: label.name,
            color: label.color.to_hex().to_string(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use universal_inbox::third_party::integrations::todoist::TodoistColor;
    use wasm_bindgen_test::*;

    #[wasm_bindgen_test]
    fn test_todoist_label_becomes_a_tag_with_its_todoist_color() {
        let label = TodoistLabel {
            name: "urgent".to_string(),
            color: TodoistColor::BerryRed,
        };

        assert!(
            Tag::from(label)
                == Tag::Colored {
                    name: "urgent".to_string(),
                    color: "b8255f".to_string(),
                }
        );
    }
}
