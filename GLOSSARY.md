# TimeTrack

One person tracking their own time on their own machines, to see where a week went and hand a stakeholder an export.

## Language

**Entry**:
A closed interval of tracked time attributed to one project.
_Avoid_: interval, row, timesheet

**Project**:
A named grouping entries belong to; archiving hides it without removing history.
_Avoid_: tag, client, account, container

**Export**:
A CSV document of every entry in a scope, oldest first, with header row.
_Avoid_: report, dump

**Export scope**:
Whether an export holds a week, a month, a custom date range, or all time.
_Avoid_: period

**Anchor**:
The instant selecting which week or month a scoped export covers; ignored by all.
_Avoid_: date, at

**Week**:
The ISO week (Monday to Sunday, local time) containing the anchor.
_Avoid_: calendar week, this week

**Month**:
The calendar month (local time) containing the anchor.
_Avoid_: this month

**Stakeholder**:
The person outside the app who receives an export.
_Avoid_: client, manager

**External source**:
A calendar or task system outside the app whose events and tasks are fetched read-only.
_Avoid_: integration, provider, feed

**Suggestion**:
A fetched event or task offered as a possible entry; it is not tracked time until confirmed.
_Avoid_: import, draft entry

**External entry**:
A confirmed suggestion recorded as a tracked entry, carrying the external source and UID so the same event is never suggested twice.
_Avoid_: calendar entry, imported entry

**Device**:
One machine running its own TimeTrack service and store, identified by a random 32-hex device id.
_Avoid_: machine, account

**Sync folder**:
A user-held replicated folder (Syncthing, Nextcloud, USB stick, NFS) that paired devices share; never a backup.
_Avoid_: cloud, server

**Sync snapshot**:
One device's encrypted file in the sync folder carrying its full merged state at publish time.
_Avoid_: backup, upload

**Sync key**:
The shared 256-bit key encrypting every sync snapshot, kept in each device's OS credential store and carried to another device only at pairing.
_Avoid_: password

**Pairing code**:
The out-of-band code that carries the sync key to a device joining an existing sync folder.
_Avoid_: invite

**Tombstone**:
A record of a deletion that travels with sync so the delete is not forgotten or resurrected.
_Avoid_: deletion log

**Watermark**:
The publish-time bound (`merged_through`) proving a device has merged every peer snapshot it has seen; tombstones compact once every active device's watermark has passed them.
_Avoid_: cursor

**Quarantine**:
A peer snapshot withheld from merging because it is older than the 90-day horizon or behind compaction, until that device re-pairs.
_Avoid_: blacklist

**Conflict**:
The losing version of a concurrent edit, kept only on the losing device's local conflict journal for review or restore; conflicts never sync.
_Avoid_: lost edit, overwrite
