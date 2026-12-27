//! Answers for the tools of riffs in a build that was made without them: the feature `riff-tools`.
//!
//! Nothing is done, and nothing is left out in silence. A riff that names a tool says in its place that this
//! build does not have it, and a call gets the same answer, with the code `feature_not_built`.

use super::{Channels, RiffTool, TOOLS, find};
use crate::*;
use recode_core::CallFacts;

/// The places that a research helper may read. There is no such helper here.
pub(crate) enum Scope {}

impl RiffTool {
    /// What a riff says in the place of the description.
    pub(crate) fn described(&self) -> String {
        format!(
            "<tool name=\"{0}\">\n{1}\n</tool>\n",
            self.name,
            self.answer()
        )
    }

    fn answer(&self) -> String {
        format!(
            "`{}` is not in this build of recode (feature_not_built). Do the work without it if that is \
             possible, and tell the person what was left out. `recode update` installs the released \
             build, which has every part; who builds it adds `--features riff-tools`.",
            self.name
        )
    }
}

impl Agent {
    pub(crate) async fn call_riff_tool(
        &self,
        call: &ToolCall,
        _: Channels<'_>,
        _: &mut impl FnMut(&Question) -> Answer,
        _: Option<&CancellationToken>,
    ) -> Result<ToolOutput, AgentError> {
        let name = call.input.get("tool").and_then(Value::as_str);
        let name = name.unwrap_or_default();
        Ok(ToolOutput::error(find(name).map_or_else(
            || {
                let names: Vec<&str> = TOOLS.iter().map(|tool| tool.name).collect();
                format!(
                    "no riff tool is called `{name}`, and this build of recode has none of them: {} \
                     (feature_not_built)",
                    names.join(", ")
                )
            },
            RiffTool::answer,
        )))
    }

    pub(crate) fn outside_research_scope(&self, _: &CallFacts) -> Option<String> {
        self.research_scope.as_ref().map(|scope| match **scope {})
    }

    pub(crate) fn helper_web_specs(&self) -> Vec<ToolSpec> {
        Vec::new()
    }

    pub(crate) async fn call_helper_web(
        &self,
        call: &ToolCall,
        _: Option<&CancellationToken>,
    ) -> Result<ToolOutput, AgentError> {
        let answer = find(&call.name).map(RiffTool::answer);
        Ok(ToolOutput::error(answer.unwrap_or_default()))
    }
}
