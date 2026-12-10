# Apply automations

Scorer automations select spans for deployed scoring functions. Topics automations connect facet prompts to conversation analysis. Both are graph `vertex` definitions managed by the Braintrust provider.

```sh
bts sync automations scorers --from examples/password_recovery.bt --dry-run
bts sync automations topics --from examples/password_recovery.bt --dry-run
```

These previews require Braintrust access to compare against existing resources. Omit `--dry-run` to apply the changes. Deploy scorer functions before syncing scorer automations, and sync Topics automations before generating their trace population.

Next: [Commands](../04-cli/01-commands.md)
