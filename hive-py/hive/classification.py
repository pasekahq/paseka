"""Card classes: the persisted provenance of a card, and the class a card created without one takes from its source."""
CLASSES = ('owner_task', 'series_run', 'system', 'followup', 'turn')
CHECK = 'CHECK(card_class IN (' + ','.join(f"'{c}'" for c in CLASSES) + '))'


def source_class(source, series=False):
    """The class of a card created without one: series_run for a recurring card, else by the prefix of its source
    (before the first `:`); None for any other source, which api.create refuses."""
    if series:
        return 'series_run'
    prefix = (source or '').split(':', 1)[0]
    if prefix in ('msg', 'ledger', 'issue'):
        return 'owner_task'
    if prefix == 'cron':
        return 'series_run'
    if prefix in ('system', 'watch', 'steward', 'auto', 'event'):
        return 'system'
    return None
