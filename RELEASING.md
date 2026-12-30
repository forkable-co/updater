# Releasing updater

updater is versioned on its own semver line. A `vX.Y.Z` tag builds + pushes the
Docker image (`ghcr.io/forkable-co/updater`) and the Helm chart
(`oci://ghcr.io/forkable-co/charts/updater`), then cuts a GitHub release — the same
shape as id0 and the gateway. (`.github/workflows/release.yml`; on a PR touching
`charts/**`/`Dockerfile` it builds-without-pushing + lints, so nothing publishes
except from a tag.)

```sh
helm lint charts/updater --set keycloak.url=http://kc:8080
git tag v0.1.0 && git push origin v0.1.0
```

The chart's `version` and `appVersion` are stamped from the tag at package time.
Once published, bump the `updater` dependency pin in the `suite` umbrella, which runs
it as an always-on component behind the gateway `/admin/updates` shell.

Still to come (the phase that lets updater *apply* upgrades): charts gain the
`org.forkable.*` signed metadata of
[`standards/releases.md`](https://github.com/forkable-co/0-contrib/blob/main/standards/releases.md),
and updater gains a namespace-scoped ServiceAccount + the `helm` executor.
