# Hue Lights MCP deployment

`deploy` installs an extracted Hue Lights MCP deployment archive on a Linux
host that runs containerd and systemd. Run it as root from the directory where
the archive was extracted:

```sh
sudo ./deploy --root .
```

The deployment archive contains:

- `deploy` — the deployment executable;
- `plugins/hue-lights-mcp/index.js` — the bundled OpenCode plugin;
- `systemd/hue-lights-mcp.service` — the systemd unit for the server container;
- `hue-lights-mcp-container.tar` — the container image archive tagged
  `hue-lights-mcp:latest`;
- `BUILD-INFO.txt` — the build stamp;
- `README.md` — this file.

## What the deploy tool does

The deploy tool validates the archive, then:

1. Installs the plugin bundle at
   `/var/lib/opencode/plugins/hue-lights-mcp/index.js` with mode `0644`.
2. Installs the systemd unit at
   `/etc/systemd/system/hue-lights-mcp.service` with mode `0644`.
3. Creates `/var/lib/hue-lights-mcp/state` and
   `/var/lib/hue-lights-mcp/data` with mode `0700` and root ownership when
   running as root. The unit bind-mounts them at `/state` and `/data` inside
   the container; the image already sets `XDG_STATE_HOME=/state` and
   `XDG_DATA_HOME=/data`.
4. Imports `hue-lights-mcp-container.tar` with `ctr images import` and ensures
   the image reference `hue-lights-mcp:latest` is present, tagging a stored
   long-form reference when needed.
5. Creates or preserves the encrypted systemd credential at
   `/etc/hue-lights-mcp/credentials/hue-lights-mcp.env.cred` with mode `0600`
   and its directory with mode `0700`.

The deploy tool never invokes `systemctl`. On success it prints the
`systemctl` commands for `hue-lights-mcp.service`; run those commands to load,
enable, and restart the service. It prints no OpenCode restart instruction
because the plugin is hot-reloaded from its staged path.

## Credential flow

Set both `HUE_APPLICATION_KEY` and `HUE_BRIDGE_CERT_SHA256` to create or replace
the encrypted credential. The deploy tool writes the two values to a private
temporary environment file and encrypts it with:

```sh
systemd-creds encrypt --with-key=host --name=hue-lights-mcp-env <input> <output>
```

The plaintext temporary file is removed after encryption, secret values are
redacted from deploy errors, and the encrypted file is installed atomically.
The unit loads it with:

```ini
LoadCredentialEncrypted=hue-lights-mcp-env:/etc/hue-lights-mcp/credentials/hue-lights-mcp.env.cred
```

When both variables are unset, an existing non-empty regular credential file is
preserved and its permissions are normalized to `0600`. A missing, empty,
symlinked, or directory credential fails closed with remediation text. Setting
only one of the two variables also fails closed so the credential cannot be
partially updated. `HUE_BRIDGE_CERT_SHA256` must be 64 lowercase hex characters
and `HUE_APPLICATION_KEY` must be 1 to 256 visible ASCII characters.

## Options

- `--root <path>` selects the extracted deployment root. The default is the
  directory containing the deploy executable.
- `--var-lib <path>` overrides `/var/lib`.
- `--etc-root <path>` overrides `/etc`.
- `--ctr <path>` overrides `/usr/bin/ctr`.
- `--systemd-creds <path>` overrides `/usr/bin/systemd-creds`.

```sh
./deploy --help
```

## Verification

The hermetic tests cover CLI parsing, staging paths and modes, archive import
and tag fallback, credential creation/preservation/fail-closed/redaction paths,
exact printed guidance, the absence of `systemctl` invocation, the deployment
archive layout, and the `//:publish` wiring:

```sh
bazel test //deploy:deploy_test //tools/release:deployment_archive_test
```

Live systemd and containerd installation is not part of the default gate.
