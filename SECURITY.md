# Security

## Reporting a vulnerability

Please report privately via GitHub: **Security → Report a vulnerability** on this
repository. Don't open a public issue for security problems.

## Verifying releases

Every release archive is built by GitHub Actions from a tagged commit and carries
a signed [build provenance attestation](https://docs.github.com/actions/security-for-github-actions/using-artifact-attestations).
Verify a download before running it:

```sh
gh attestation verify keybeacon-aarch64-apple-darwin.tar.gz --repo Shreda/keybeacon
```

Each release also includes `SHA256SUMS`:

```sh
shasum -a 256 -c SHA256SUMS --ignore-missing
```

Releases are immutable: once published, their assets can't be changed.

## Threat model

* The daemon listens on `127.0.0.1` only by default. Anything running as you on
  that machine can change the key's colour; that's the extent of it. It never
  writes the key's EEPROM and only sends VIA lighting commands.
* POSTs require an `X-Keybeacon` header, so web pages can't drive the light
  (browsers can't send custom headers cross-origin without a CORS preflight,
  which the daemon never approves).
* Listening on `0.0.0.0` (needed for WSL NAT mode) exposes the same
  unauthenticated endpoint to your network; firewall it to the WSL subnet.
* Hook payloads (which include your working directory and session id) are sent
  only to the daemon URL you configure and are not stored.
