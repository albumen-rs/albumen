# Contributing to `albumen`

The rules that apply to every repository in the `albumen-rs` organization live
in the organization-wide
[contributing guide](https://github.com/albumen-rs/.github/blob/main/CONTRIBUTING.md).
Read it first. In short:

- Every commit is signed off: `git commit -s`.
- Commit messages follow Conventional Commits.
- Before opening a pull request, `cargo test --workspace`, `cargo fmt
  --check`, and `cargo clippy --workspace --all-targets -- -D warnings` must
  pass locally.
- Never commit photos with personal data, and never commit secrets.

## Specific to this repository

- **Format changes** follow the format-change process in the organization
  guide: discussion first, then an ADR in `docs/adr/`, then `spec/SPEC.md`,
  test vectors, and the implementation, all in one pull request.
- **New dependencies** must be permissively licensed and accepted by
  `deny.toml`. Core crates must not pull in GPL, AGPL, or LGPL code.
- **Codecs** live in `crates/albumen-codecs`, one module per codec, and must
  be lossless or refuse the input.
- **Test images** must be synthetic or come from
  [`albumen-corpus`](https://github.com/albumen-rs/albumen-corpus).
- **Security and data-loss reports** are private. See the organization
  [security policy](https://github.com/albumen-rs/.github/blob/main/SECURITY.md).
