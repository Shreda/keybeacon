# Security

## Reporting a vulnerability

Report it privately from the repository's Security tab ("Report a vulnerability").
Please don't open a public issue.

## Verifying releases

GitHub Actions builds every release from a tagged commit and signs build provenance for
each archive. Releases are immutable, so their files can't be replaced after publishing.

With `gh` 2.49 or later:

```sh
gh attestation verify keybeacon-aarch64-apple-darwin.tar.gz --repo Shreda/keybeacon
```

Each release also has a `SHA256SUMS` file:

```sh
shasum -a 256 -c SHA256SUMS --ignore-missing
```

## Threat model

The daemon listens on `127.0.0.1` by default. Any program running on that machine can
change the key's colour, and nothing else: the daemon only sends lighting commands and
never writes to the key's storage.

POST requests need an `X-Keybeacon` header. Browsers can't add that header to a
cross-site request without a CORS preflight, which the daemon never approves, so web
pages can't drive the light. The daemon also rejects any `Host` other than `localhost`
or an IP address, which blocks DNS rebinding.

`--listen 0.0.0.0:17811` (for WSL without mirrored networking) exposes the same
unauthenticated endpoint to your network. Restrict the port to the WSL subnet in your
firewall.

Hook events include your working directory and session id. They go only to the daemon
URL you configure and are kept in memory, not on disk.
