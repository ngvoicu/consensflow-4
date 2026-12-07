# ConsensFlow 4 update feeds

This orphan branch holds only the signed desktop update feeds, one per channel:
`alpha.json`, `stable.json` and `canary.json`. The desktop app reads them from
`https://raw.githubusercontent.com/ngvoicu/consensflow-4/refs/heads/feeds/<channel>.json` and trusts a
feed only if its Ed25519 signature verifies against a key built into the app.

The branch is written only by CI (`scripts/publish-feed.sh`, from `release.yml` and
`feeds.yml`), one fast-forward commit at a time and never force-pushed. A feed only ever
moves to a newer version. Do not commit here by hand.
