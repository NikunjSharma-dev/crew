# Contributing

    cargo test --release && cargo build --release
    python3 -m unittest discover -s tests

- Keep dependencies few; each one needs a reason.
- `core.rs` is snapshots and everyday Git, `fleet.rs` the shared board, `identity.rs` keys and trust,
  `agents.rs` agent setup and the hook, `main.rs` the command line and MCP server.
- A change to the board format must update PROTOCOL.md.
- Add a test with each change. A change must never lose uncommitted work.
