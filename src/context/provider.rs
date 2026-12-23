//! The context provider: the one task manager whose project tree is mirrored into contexts. The
//! other one keeps syncing tasks, but its projects create no contexts.

use super::UpstreamProvider;

/// What decides the context provider of a user
#[derive(Debug, PartialEq, Clone, Eq)]
pub struct ContextProviderInputs {
    /// The provider the user chose, if any
    pub setting: Option<UpstreamProvider>,
    /// The task managers the user connected, a failing or paused connection included
    pub connected: Vec<UpstreamProvider>,
    /// The connected task managers whose connection is paused: its credential is gone
    pub paused: Vec<UpstreamProvider>,
    /// The task managers whose project tree is mirrored, their inbox aside
    pub mirrored: Vec<UpstreamProvider>,
}

impl ContextProviderInputs {
    pub fn context_provider(&self) -> Option<UpstreamProvider> {
        context_provider(self.setting, &self.connected, &self.mirrored)
    }

    /// The context provider when it is connected and not paused: the one a new context at the root
    /// is created in
    pub fn connected_context_provider(&self) -> Option<UpstreamProvider> {
        self.context_provider().filter(|context_provider| {
            self.connected.contains(context_provider) && !self.paused.contains(context_provider)
        })
    }

    /// Both task managers are connected and none was chosen: the context provider is to be
    /// stored, so that it no longer depends on which tree happens to be mirrored
    pub fn needs_pinning(&self) -> bool {
        self.setting.is_none() && self.connected.len() > 1
    }
}

/// The context provider of a user: `setting` whatever its connection state, so that a disconnect
/// never moves the tree, else the only task manager connected, or with both connected, the one
/// whose tree is already mirrored (`mirrored`), Todoist otherwise. `None` without a setting nor a
/// connected task manager.
pub fn context_provider(
    setting: Option<UpstreamProvider>,
    connected: &[UpstreamProvider],
    mirrored: &[UpstreamProvider],
) -> Option<UpstreamProvider> {
    if setting.is_some() {
        return setting;
    }
    let todoist = connected.contains(&UpstreamProvider::Todoist);
    let ticktick = connected.contains(&UpstreamProvider::TickTick);
    match (todoist, ticktick) {
        (false, false) => None,
        (true, false) => Some(UpstreamProvider::Todoist),
        (false, true) => Some(UpstreamProvider::TickTick),
        (true, true) => match mirrored {
            [only] => Some(*only),
            _ => Some(UpstreamProvider::Todoist),
        },
    }
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;

    use UpstreamProvider::{TickTick, Todoist};

    #[rstest]
    #[case::nothing_connected(None, &[], &[], None)]
    #[case::only_todoist(None, &[Todoist], &[], Some(Todoist))]
    #[case::only_ticktick(None, &[TickTick], &[TickTick], Some(TickTick))]
    #[case::a_setting_for_a_disconnected_one(Some(TickTick), &[Todoist], &[TickTick], Some(TickTick))]
    #[case::a_setting_with_nothing_connected(Some(TickTick), &[], &[TickTick], Some(TickTick))]
    #[case::both_and_nothing_mirrored(None, &[Todoist, TickTick], &[], Some(Todoist))]
    #[case::both_and_two_trees(None, &[TickTick, Todoist], &[TickTick, Todoist], Some(Todoist))]
    #[case::both_and_the_ticktick_tree_first(None, &[Todoist, TickTick], &[TickTick], Some(TickTick))]
    #[case::both_and_a_setting(Some(TickTick), &[Todoist, TickTick], &[Todoist], Some(TickTick))]
    fn test_the_context_provider(
        #[case] setting: Option<UpstreamProvider>,
        #[case] connected: &[UpstreamProvider],
        #[case] mirrored: &[UpstreamProvider],
        #[case] expected: Option<UpstreamProvider>,
    ) {
        assert_eq!(context_provider(setting, connected, mirrored), expected);
    }

    #[rstest]
    #[case::connected(Some(TickTick), &[Todoist, TickTick], &[], Some(TickTick))]
    #[case::disconnected(Some(TickTick), &[Todoist], &[], None)]
    #[case::paused(Some(TickTick), &[Todoist, TickTick], &[TickTick], None)]
    #[case::nothing_chosen(None, &[Todoist], &[], Some(Todoist))]
    fn test_the_connected_context_provider(
        #[case] setting: Option<UpstreamProvider>,
        #[case] connected: &[UpstreamProvider],
        #[case] paused: &[UpstreamProvider],
        #[case] expected: Option<UpstreamProvider>,
    ) {
        let inputs = ContextProviderInputs {
            setting,
            connected: connected.to_vec(),
            paused: paused.to_vec(),
            mirrored: vec![],
        };
        assert_eq!(inputs.connected_context_provider(), expected);
    }
}
