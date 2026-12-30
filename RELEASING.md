# Releasing updater

updater is versioned on its own semver line. A `vX.Y.Z` tag will build + push the
Docker image (`ghcr.io/forkable-co/updater`) and a Helm chart
(`oci://ghcr.io/forkable-co/charts/updater`), the same shape as id0 and the gateway —
stamped with the signed OCI metadata every suite chart carries
([0-contrib `standards/releases.md`](https://github.com/forkable-co/0-contrib/blob/main/standards/releases.md)).

That packaging (the `charts/updater/` chart + `release.yml`) lands with the phase that
gives updater something to deploy — a namespace-scoped ServiceAccount and the `helm`
executor. **Phase 1 is read-only and ships no chart yet**; it is exercised from source
(`cargo run`) and via CI (clippy + unit tests).

The chart, when added, is also wired into the `suite` umbrella as an always-on
component behind the `/admin` shell.
