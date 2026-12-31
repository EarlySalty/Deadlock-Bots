# Sweep over the full branch diff

Classes 1 to 9: review of 699d40a70. Classes 10 to 17: review of f38ffcc92. Where a later class replaced an earlier solution, the earlier entry says so.

# Review of 699d40a70

All 14 findings confirmed against the code. Paths are relative to `rust/bin/dl-central-migrate/`.

## 1. Rows and values recognised by server or by comparison, not by origin (findings 1, 2, 3, 4, 10, 11)

Pattern: every statement that selects its rows by `guild_id` or by equality with today's source. Cause: the tool kept no record of what it wrote. Now it does (`src/guild_backfill/origin.rs`, `TASK.md` "Origin"). 13 members:

| Member | Result |
|---|---|
| `delete_without_source` | fixed: home rows and own rows of other servers; a differing home row of another program stops the run unless `--replace-home` is given |
| `upsert` | fixed: updates only home rows and own rows |
| `extra_in_new` | fixed: home rows and own rows of other servers |
| `home_without_source` | fixed, now `count_without_source` with the same rows as the delete |
| `foreign_without_source` | fixed: only rows the tool did not write |
| `missing_in_new` | exempt: already compares every old row with every server |
| `undo_home` | fixed: replaced by `undo_copies`, own rows only |
| `undo_foreign_copies` | fixed: replaced by `undo_copies` |
| `undo_fill` | fixed: replaced by `undo_values`, recorded value and proof of origin (class 13) |
| `cases_step`, undo | fixed: same statement as the fills |
| undo without precondition in `work` | fixed: home rows of other origin stop it |
| `cases_step`, apply | exempt: fills only empty values of home cases without `review_post` |
| home rows of another program under `--replace-home` | exempt: a repeated S4 has to bring the home rows back to the old tables; needs the explicit flag |

Pairs with the row's own server: router feedback, beta tickets, beta poll, voice watch. All four are covered by the test for moved and deleted sources.

Counters in `PairCounts` that do not affect the result: `foreign_without_source` (rows of others, information only), `without_source` (state before the run, checked again by `extra_in_new`), `hidden_persons` (information), `old_rows`, `home_rows`, `inserted`, `updated`, `deleted` (sizes). All exempt.

Last allowed step in the texts: `TASK.md` "Limit" and `README.md` said S9 for the way back; fixed to S4, and the tool enforces it.

## 2. Undo reports success although values remain (findings 5, 9)

Pattern: each write of the apply (20 pairs, 9 fills, 1 cases update) and each branch that skips `differences` in undo. 3 branches:

| Member | Result |
|---|---|
| `pair_step` | fixed: counts after the delete, since class 12 with a wider condition than the delete |
| `fill_step` | fixed: counts recorded values after the reset; no dependency on the parent |
| `cases_step` | fixed: same; no dependency on the configured channel |

A remainder rolls back and exits non-zero. `survey_waves`, `claimed_threads` and `notification_log` are never written, so there is nothing to undo.

## 3. Repair condition narrower than check condition (finding 6)

Pattern: `FILLS` entries with a parent. 6 members, all fixed through the shared condition `to_fill`: feedback responses, mate ratings, survey responses, faq messages, rename requests, lane tag filter. Fill and check now use the same expression. A value set by someone else is counted, not repaired. The cases update already had equal conditions: exempt. For the pairs, the only gap left between repair and check is a row of another server written by someone else with the key of an old row; that rollback is intended.

## 4. Equal but not identical values (finding 7)

Pattern: comparison of copied columns with type equality. 4 places, all fixed through `exact` (text form, collation `C`, every copied column, so numeric, float, jsonb and collations are covered): `upsert`, `missing_in_new`, `extra_in_new`, comparison of home rows of other programs. Key columns in `same_key` are exempt: they are ids, dates and text with the default collation, and the primary key uses the same equality.

## 5. Conditions that decide commit or exit code without a test (finding 8)

| Condition | Red test when weakened |
|---|---|
| `is_clean` in `attempt` | `ungleichheit_nach_der_kopie_rollt_alles_zurueck_...`, `rueckweg_meldet_uebernommene_werte_...` |
| `mode.keeps` in `attempt` | `probelauf_prueft_alles_und_hinterlaesst_nichts` |
| `blockers` in `is_clean` | unit test `unterschiede_und_hindernisse_sind_nie_sauber`, `nicht_uebertragbare_zeilen_...` |
| `missing_in_new`, `extra_in_new`, fills, cases in `differences` | the same unit test, now one case each |

Tried in the code, each run red, then restored: commit on empty blockers instead of `is_clean`; commit in every writing mode; upsert without the origin limit; undo without the check for other writers; comparison without the text form.

## 6. Persons with a privacy opt-out copied without a line (finding 13)

Pattern: pairs with a person id in key or value. 20 members: 19 count now (`Pair::persons`), among them both ids of co-players and lane bans, `set_by` of the moderator tags, `subject_id` of the brain usage only for persons, and the voice watch through the Steam link. `voice.rename_global_state` holds no person: exempt. Router feedback keeps its stop because its privacy trigger is switched off for the copy. The nine filled tables and the cases are exempt: nothing is copied there.

## 7. Second source for empty servers (finding 12)

Pattern: tables with the same id and a server, for each of the 9 tables. Counts and the decision of the orchestrator are in `TASK.md` "Left empty after a run". Not built: the session log is not a parent row. 3 tables have rows left empty (mate ratings, rename requests, tag filter), plus 2 feedback responses without any source.

## 8. Statements the source scan cannot see (finding 14)

Pattern: `format!` with `FROM`, `UPDATE`, `INTO` or `JOIN` followed by a placeholder, non-test code. 27 statements in this branch: 20 in `sql.rs`, 4 in `preflight.rs`, 2 in `pair_step`, 1 in `origin.rs`. All exempt as code, because the table lists are fixed in `tables.rs` and every statement is meant to cover the whole table or is limited by server or origin. The claim in `TASK.md` "Checks" is corrected: the scan covers only the literals with a table name, which are the two statements in `cases_step`.

## 9. Proof against the old code

Run on 31 December 2026 in a scratch copy of 699d40a70. The test file of this branch was adapted only where it names items the old code does not have: type names, the `--replace-home` halves of two tests, and the counters `set_by_others` and `hidden_persons`. All other assertions are unchanged. On the old code 16 tests pass and 10 fail, each on its own assertion; on this branch all 26 pass.

| Finding | Test, or probe of the reviewer | Old code | This branch |
|---|---|---|---|
| 1, 11 copies of other servers stay | `kopien_anderer_server_folgen_...` | red: 2 rows for one person instead of 1. The test stops there; that a copy with a deleted source also stays (1 row) is shown by the reviewer's probe | green, 0 rows in the probe |
| 2 undo leaves such copies | reviewer's probe for moved sources; reviewer's fuzz run | 2 rows left; 7, 9, 12 and 9 rows left in the four tables with the row's own server | 0 left in both |
| 3, 10 undo removes values of others | `rueckweg_ohne_lauf_laesst_werte_...` | red: clears a value it never wrote | green |
| 3, 10 apply replaces home rows of others | `heimatzeilen_anderer_programme_...` | red: overwrites and deletes them | green |
| 4 foreign row overwritten | `ungleichheit_nach_der_kopie_...`; reviewer's probe | red: overwritten, and gone after undo | green: nothing changed, row still there |
| 5, 9 leftovers after undo | `rueckweg_nimmt_nur_eigene_fuellwerte_...` | red: case, tag filter, rename request and rating keep their values | green |
| 6 changed parent blocks every run | `fuellwerte_folgen_einem_serverwechsel_...` | red: run rolls back | green |
| 7 number notation | `gleiche_zahl_in_anderer_schreibweise_...` | red: difference not seen | green |
| 8 commit rule without a test | `ungleichheit_nach_der_kopie_...` | red only because of finding 4. The rule itself was correct there; its proof is the mutant in class 5 | green |
| 13 hidden persons not shown | `zeilen_gesperrter_personen_...` | red: no warning in the output | green |
| 12, 14 documentation only | none | not testable | documented |

Two more red tests, `rueckweg_meldet_uebernommene_werte_...` and `eigene_zeilen_bleiben_nach_aufraeumen_...`, check the new record of origin: the old undo also clears a value or row that can no longer be proven to be its own. They belong to no single finding. Since class 10 the first one expects a stop before the write. The reviewer's nine probes only print results; they were run on both states. The two that found no defect (killed connections; two runs at once and active writers) behave the same on both.

# Review of f38ffcc92

All 8 findings confirmed against the code. The reviewer's probes show the old behaviour; the tests named here are in `tests/guild_backfill.rs`.

## 10. Undo touches or passes over what another writer has taken over (finding 1)

Search rule: every reset of `undo_values`, for each target the question which other writer can hold the same value. 10 members: 9 filled tables and the cases.

| Member | Result |
|---|---|
| cases | fixed: a case is the tool's only without `review_post`; one that the new writer has taken over in the same channel stops the way back. Test `rueckweg_haelt_an_sobald_der_neue_schreibweg_...` |
| survey responses, claimed threads, lane tag filter | fixed: `xmin` has to be the tool's, see class 13 |
| feedback responses, mate ratings, faq messages, rename requests | exempt: same generated row, same value. No program sets the server on existing rows today, and the way back ends with S4 |
| survey waves, notification log | exempt: no parent, never written |

Same question for the apply: an open case that already carries the configured channel, or has no usable creation time, now stops the run (`faelle_ohne_beweisbare_herkunft_...`).

## 11. Discord ids in the record (finding 2)

Search rule: every value written to `bot.kv_store` in the branch diff, and every record key taken from a target. 3 statements, 10 targets.

| Member | Result |
|---|---|
| case id (contains a message id) | fixed: only channel and time |
| thread id in claimed threads, lane channel id in the tag filter | fixed: only the value. The tool never ran live, so no such key was ever stored |
| wave in survey responses | was no Discord id; the record now holds only the value |
| feedback responses, mate ratings, faq messages, rename requests, survey waves, notification log | exempt: generated row numbers, no meaning outside the table |
| `runs:`, `others:` | exempt: transaction ids |

One new namespace, `guild_backfill`. `privacy.rs` needs no entry because nothing in it leads to a person. Test `echte_personenloeschung_...` runs the real deletion and searches the record.

## 12. Rows that lose their mark are forgotten in silence (finding 3)

Search rule: every use of `wrote_row(` that decides about rows with a server other than home, for the 4 pairs with the row's own server (router feedback, beta tickets, beta poll, voice watch), and every count after a write that repeats the write's condition. 10 members.

| Member | Result |
|---|---|
| `delete_without_source`, `count_without_source`, `upsert`, `extra_in_new` through `managed` | fixed: they still touch only proven rows, and the rest is no longer silent: `unknown_without_source` counts as a difference and stops the apply |
| `foreign_without_source` | fixed: `fremd_unbekannt` and `davon_ohne_quelle` name the unknown part |
| undo precondition | fixed: stops on any foreign row of unknown origin |
| `undo_copies` | exempt: must delete proven rows only |
| count after `undo_copies` | fixed: `rows_left_by_undo` counts every home row, own row and unknown foreign row |
| count after `undo_values`, fills and cases | fixed: `noted_values` counts without the proof used by the reset |
| the baseline in `origin.rs` | new: foreign rows present before the first run |

Tests: `kopien_anderer_server_ohne_herkunft_...` (changed row and table rewrite; undo, check and apply), `wirkungsloses_entfernen_...` (a delete and a reset without effect are noticed).

## 13. Recorded key without proof that it is still the same row (finding 4)

Search rule: targets that used the row id as proof while the key is not generated by the database. 10 targets: 6 have generated ids and keep `Proof::Row`. 4 fixed: lane tag filter and claimed threads (`Proof::Run`), survey responses (already `xmin`, now the same path), cases (`Proof::OpenCase`). Test `neu_angelegter_filter_...`.

## 14. Record overwritten by a later run (finding 5)

Search rule: every `||` on the record and what a key collision loses. 2 members. `noting`: fixed for survey responses, whose key was the wave with one value; now the value itself is the key, so all values stay. For `Proof::Row` a collision is the same row with its new value, which is correct. For cases it is the same channel with a later time, which only widens the covered span; the apply blocker keeps foreign cases out of it. `note` appends to an array: exempt. Test `umfragewert_bleibt_bekannt_...`.

## 15. Message names the wrong cause (finding 6)

Search rule: every way the undo can end unclean and the text it prints. 5 members. Fixed: foreign survey answer (no longer counted at all, `umfrageantwort_eines_anderen_...`), changed or unprovable value, case taken over, foreign row of unknown origin; each has its own text before the first write. Home rows of others already had one. "Übernommene Werte blieben zurück" is now printed only when a delete or reset had no effect.

## 16. Transaction ids compared without a cluster mark (finding 7)

Search rule: `xmin`, `xact_id` and every stored number compared with them. 2 stored lists, `runs` and `others`: both fixed, the key carries the system identifier. The third use, the id of the current transaction, is not stored before it is used: exempt. Test `laufnummern_eines_anderen_clusters_...`. A restore into another database of the same cluster is safe, transaction ids are not used twice there.

## 17. Counter printed but never set (finding 8)

Search rule: each field of `PairCounts` and `FillCounts` against each path of `pair_step`, `fill_step` and `cases_step`, in all four modes. 12 + 5 number fields.

| Member | Result |
|---|---|
| cases, `set_by_others` | fixed: channels of open cases that are not the tool's |
| fills without a parent, `set_by_others` | fixed: counted for all 9 tables, not only the 6 with a parent |
| undo, `missing_in_new` and `unknown_without_source` | fixed: printed as `-`, they are not compared there |
| `inserted`, `updated`, `deleted`, `changed` in check; `inserted`, `updated` in undo | exempt: 0 is the true number of rows written |
| `differences` of fills without a parent | exempt: nothing to compare, 0 is true |
| all others | exempt: set on every path |

Test `werte_anderer_programme_werden_bei_faellen_und_fuellungen_gezaehlt`.

## 18. Proof against f38ffcc92

Run on 31 December 2026 in a scratch copy of f38ffcc92 with the test file of this branch. Two adaptations: one assertion on the counter `unknown_foreign`, which the old code does not have, was removed, and the cluster test writes the key `runs`, the only one the old code reads. On the old code 26 tests pass and 10 fail, each on its own assertion; on this branch all 36 pass, three runs in a row.

| Finding | Test, red on the old code | Old behaviour |
|---|---|---|
| 1 | `rueckweg_haelt_an_sobald_der_neue_schreibweg_...` | undo clears the channel and reports success |
| 2 | `echte_personenloeschung_...` | the record still holds the reference after the deletion |
| 3 | `kopien_anderer_server_ohne_herkunft_...` | undo reports success, the copy stays |
| 4 | `neu_angelegter_filter_...` | undo clears the server of the new row and reports success |
| 5 | `umfragewert_bleibt_bekannt_...` | undo reports success, the earlier value is forgotten |
| 6 | `umfrageantwort_eines_anderen_...` | undo rolls back with the misleading text |
| 7 | `laufnummern_eines_anderen_clusters_...` | the foreign home row is deleted as the tool's own |
| 8 | `werte_anderer_programme_...` | the cases line shows 0 |
| apply side of 1 | `faelle_ohne_beweisbare_herkunft_...` | the run does not stop |
| text of 6 | `rueckweg_meldet_uebernommene_werte_...` | rolls back after the write without naming the cause |

`wirkungsloses_entfernen_...` passes on both; it guards the count after the write.
