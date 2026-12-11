//! `vm_exec`: one command in the pooled unkernel VM (see `crate::sandbox`), which runs outside the
//! booth. The call can ask for the network. It gets it only where the run's own commands may use
//! the network, so a model cannot reach the network through the VM when the person kept it off.

use std::path::Path;

use recode_core::ToolOutput;
use recode_core::config::BoothNetwork;
use serde_json::json;

use super::PreparedCall;
use crate::{Booth, ExecutionOptions};

/// The code on a `vm_exec` call refused because it asked for a network the run's commands lack.
const VM_NETWORK_REFUSED: &str = "vm_network_refused";

/// Run a prepared `vm_exec` call whose path has been checked.
pub(super) fn run(root: &Path, call: &PreparedCall, options: &ExecutionOptions) -> ToolOutput {
    if call.sandbox_network && !commands_have_network(options) {
        return ToolOutput::error(
            "vm_exec did not run: it asked for the network, and commands in this run have none. \
             Run it without \"network\": true. To let both reach the network, the person can run \
             with --booth-network allow or set booth.network to allow in their settings.",
        )
        .with_data(json!({"code": VM_NETWORK_REFUSED}));
    }
    crate::sandbox::run_pooled_exec(
        root,
        call.content.as_deref().unwrap_or_default(),
        call.sandbox_preset.as_deref(),
        call.sandbox_network,
        call.timeout_ms,
    )
}

/// Whether `execute_command` in this run may reach the network: with no booth, or with a booth
/// whose network is `allow`. The VM booth has no network device.
fn commands_have_network(options: &ExecutionOptions) -> bool {
    match options.booth {
        Booth::Off => true,
        Booth::Auto | Booth::Required => options.network == BoothNetwork::Allow,
        Booth::Vm => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands_have_the_network_with_no_booth_or_a_booth_that_allows_it() {
        use BoothNetwork::{Allow, Deny, Loopback};
        let cases = [
            (Booth::Off, Deny, true),
            (Booth::Required, Allow, true),
            (Booth::Auto, Allow, true),
            (Booth::Required, Deny, false),
            (Booth::Auto, Loopback, false),
            (Booth::Vm, Allow, false),
        ];
        for (booth, network, expected) in cases {
            let options = ExecutionOptions {
                booth,
                network,
                ..ExecutionOptions::default()
            };
            assert_eq!(
                commands_have_network(&options),
                expected,
                "{booth:?} {network:?}"
            );
        }
    }
}
