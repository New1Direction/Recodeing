//! Which names `routing.channels` may have.

use super::{ReadLayer, Seg, SettingsError, layer_holding};
use recode_core::Channel;
use recode_core::config::Settings;

/// Channel names `routing.channels` once took, whose routes were removed.
const REMOVED_CHANNELS: [&str; 4] = ["bounce", "scope", "sleeve", "aside"];

/// The first name under `routing.channels` that is not a routed channel, as an error naming the
/// key and the file that set it. A name that routes nothing is refused rather than ignored.
pub(super) fn channel_error(settings: &Settings, read: &[ReadLayer]) -> Option<SettingsError> {
    let routed: Vec<&str> = Channel::ROUTED
        .iter()
        .map(|channel| channel.as_str())
        .collect();
    let name = settings
        .routing
        .channels
        .keys()
        .find(|name| !routed.contains(&name.as_str()))?;
    let channels = routed.join(" and ");
    let message = if REMOVED_CHANNELS.contains(&name.as_str()) {
        format!("the `{name}` channel was removed; delete this entry (the channels are {channels})")
    } else if name == "main" {
        format!(
            "the main channel follows the take's gain, so set it under `gain` (the channels here are {channels})"
        )
    } else {
        format!("there is no `{name}` channel; the channels are {channels}")
    };
    let path = [
        Seg::Key("routing".to_string()),
        Seg::Key("channels".to_string()),
        Seg::Key(name.clone()),
    ];
    Some(SettingsError::Invalid {
        key: format!("routing.channels.{name}"),
        file: layer_holding(read, &path).and_then(|holder| holder.layer.path.clone()),
        message,
    })
}
