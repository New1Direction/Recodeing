# Security reporting

Please do not report security vulnerabilities, credentials, private dashboard links, or sensitive
project content in public issues or pull requests.

Please report security vulnerabilities privately through GitHub's enabled [Private Vulnerability Reporting channel](https://github.com/New1Direction/Recodeing/security/advisories/new) (Security tab → Advisories → Report a vulnerability). Include a minimal reproduction, the affected version or commit, and the impact when you can do so without exposing secrets. There is no published response-time commitment at this early stage.

Recodeing can send project content to a model provider, and redaction does not catch every secret.
By default (`v1.4.0`), `recode` starts in `ask` permission mode with the OS sandbox (`--booth`) enabled unless configured otherwise. Read [safety and boundaries](docs/SAFETY.md) for permissions, sandbox limitations, data handling, and the workspace runtime.
