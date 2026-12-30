# Contributing

Bug reports, ideas and pull requests are welcome. For a larger change, please open an issue first.

## Building and testing

See **Building** in the [README](README.md). Before a pull request:

```
cargo test --workspace
cargo clippy --workspace --all-targets
```

The tests start throwaway servers on this computer only. Those for SSH need `sshd` and are skipped without it.

## What matters here

- **Passwords:** hold them in `Secret`. Never put them in logs, error messages or the command line of another program.
- **Server identity:** check it before anything secret is sent.
- **Remote data:** everything a server sends may be hostile, file names and terminal output included.
- **Size:** RustGate is one small program. Please explain why a new dependency is worth it.
- **Words:** plain and short, and say what the user can do next.

Do not add real addresses, names or passwords to tests, examples or screenshots. Use `192.0.2.x` and `example.com`.

## License

Unless you say otherwise, what you contribute is licensed under both MIT and Apache-2.0, like the rest of the project, without additional terms.
