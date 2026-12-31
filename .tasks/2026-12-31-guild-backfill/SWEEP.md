# Sweep over the full branch diff, review of 699d40a70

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
| `undo_fill` | fixed: replaced by `undo_values`, recorded row and value |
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
| `pair_step` | fixed: counts own rows after the delete |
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

Pattern: `format!` with `FROM`, `UPDATE`, `INTO` or `JOIN` followed by a placeholder, non-test code. 23 statements in this branch: 18 in `sql.rs`, 3 in `preflight.rs`, 2 in `pair_step`. All exempt as code, because the table lists are fixed in `tables.rs` and every statement is meant to cover the whole table or is limited by server or origin. The claim in `TASK.md` "Checks" is corrected: the scan covers only the literals with a table name, which are the two statements in `cases_step`.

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

Two more red tests, `rueckweg_meldet_uebernommene_werte_...` and `eigene_zeilen_bleiben_nach_aufraeumen_...`, check the new record of origin: the old undo also clears a value or row that can no longer be proven to be its own. They belong to no single finding. The reviewer's nine probes only print results; they were run on both states. The two that found no defect (killed connections; two runs at once and active writers) behave the same on both.
