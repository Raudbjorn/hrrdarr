# Migration policy

`src/db/mod.rs` is the runtime migration owner. Migration files are immutable once
published and their checksums are part of the database history.

`tools/check_migrations.py` checks filename shape and rejects new duplicate prefixes.
The duplicate `0080` prefix is a documented legacy exception because both files are
already part of the published lineage. Historical gaps are reported but not rewritten.
A new migration must advance the current highest prefix:

```sh
python3 tools/check_migrations.py
python3 tools/check_migrations.py --new-prefix 0144
```

Do not renumber or squash published migrations without an explicit compatibility plan.
