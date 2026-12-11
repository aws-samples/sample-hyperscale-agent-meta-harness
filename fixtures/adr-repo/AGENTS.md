# fixtures/adr-repo

## Purpose

## Ownership

Owned by `fixtures/AGENTS.md`. No live row seeds `repo/` yet: a stage run on it is the maintainers' work.

## Local Contracts

- `repo/docs/adr/index.md`: the light index, one table row per record (id, title, status, date, superseded-by, paths, summary), written from the
  front blocks by the script of the export recipe in `docs/user-guide.md` ("Architecture decision records"); a record's row changes with its front block.
- Synthetic: the service, the records and the requests are written for this fixture; no customer text.

## Work Guidance

## Verification

```bash
python3 -m unittest discover -s scripts/tests -p
cd fixtures/adr-repo/repo && python3 -m unittest discover -s tests
```

## Child DOX Index

None.
