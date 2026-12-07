# Contributing and feedback

Thanks for trying Agent Console. It is early and experimental, and feedback is the most
useful thing you can give it.

## Issues are welcome, but they are public

Everything you post in an issue, pull request or comment on this repository is visible to
anyone. **Only post public information.** Do not include:

- proprietary or confidential source code, or code you do not have the right to share
- internal URLs, hostnames, IP addresses, ticket links or project names
- customer, user or personal data
- secrets of any kind: API keys, tokens, passwords, webhook secrets, cookies, private keys
- logs, transcripts or screenshots that contain any of the above

If you are reporting a problem from inside a work environment, reduce it to a minimal,
generic example (for instance with the mock engine: `ENGINES=mock`) and redact anything
that is not safe to publish. If in doubt, leave it out. If you find a security problem,
please do not open a public issue; describe it in general terms and ask for a private
contact channel, or use GitHub's private vulnerability reporting if it is enabled.

## Filing a good issue

- Use the **Bug report** or **Feature request** template.
- Say what you did, what you expected and what happened. Include your OS, how you started
  the console, and the engine (Claude, Grok or mock).
- Keep one problem per issue. Small, reproducible reports get fixed fastest.

Labels: `bug`, `enhancement` and `feedback`. The `nightly` label marks items picked up by
the nightly build, which turns accumulated feedback into changes on the `nightly` branch for
review. Nothing is merged to `main` without a human review.

## Pull requests

Small, focused pull requests are welcome. Before opening one:

```sh
bun install
bun run check      # tsc and oxlint
cargo test
bun test
```

Use bun, not npx. Browser tests run only in Docker (`bun run e2e`), never on the host.
Never commit state directories, logs, `.env` files, keys or screenshots of private content.