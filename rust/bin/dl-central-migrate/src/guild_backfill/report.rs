use std::fmt;

use super::tables::{LATER, PAIRS};
use super::Mode;

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct PairCounts {
    pub table: &'static str,
    pub old_rows: i64,
    pub home_rows: i64,
    pub inserted: i64,
    pub updated: i64,
    pub deleted: i64,
    pub without_source: i64,
    pub foreign_without_source: i64,
    pub unknown_foreign: i64,
    pub unknown_without_source: i64,
    pub missing_in_new: i64,
    pub extra_in_new: i64,
    pub hidden_persons: i64,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct FillCounts {
    pub table: &'static str,
    pub changed: i64,
    pub with_guild: i64,
    pub without_guild: i64,
    pub differences: i64,
    pub set_by_others: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Report {
    pub mode: Mode,
    pub blockers: Vec<String>,
    pub pairs: Vec<PairCounts>,
    pub fills: Vec<FillCounts>,
    pub cases: FillCounts,
    pub committed: bool,
}

impl Report {
    pub fn new(mode: Mode) -> Self {
        Self {
            mode,
            blockers: Vec::new(),
            pairs: Vec::new(),
            fills: Vec::new(),
            cases: FillCounts::default(),
            committed: false,
        }
    }

    pub fn differences(&self) -> i64 {
        let pairs: i64 = self
            .pairs
            .iter()
            .map(|pair| pair.missing_in_new + pair.extra_in_new + pair.unknown_without_source)
            .sum();
        let fills: i64 = self.fills.iter().map(|fill| fill.differences).sum();
        pairs + fills + self.cases.differences
    }

    pub fn changed_rows(&self) -> i64 {
        let pairs: i64 = self
            .pairs
            .iter()
            .map(|pair| pair.inserted + pair.updated + pair.deleted)
            .sum();
        let fills: i64 = self.fills.iter().map(|fill| fill.changed).sum();
        pairs + fills + self.cases.changed
    }

    pub fn is_clean(&self) -> bool {
        self.blockers.is_empty() && self.differences() == 0
    }

    fn compared(&self, rows: i64) -> String {
        if self.mode == Mode::Undo {
            "-".into()
        } else {
            rows.to_string()
        }
    }

    fn outcome(&self) -> &'static str {
        if !self.blockers.is_empty() {
            return "Abgebrochen, es wurde nichts geändert.";
        }
        match (self.mode, self.is_clean()) {
            (Mode::Check, true) => "Prüfung bestanden, alle Paare sind gleich.",
            (Mode::Check, false) => "Prüfung nicht bestanden, es gibt Unterschiede.",
            (Mode::Undo, false) => "Übernommene Werte blieben zurück, alles zurückgerollt.",
            (_, false) => "Gleichheit nicht erreicht, alles zurückgerollt.",
            (Mode::DryRun, true) => "Probelauf bestanden, alles zurückgerollt.",
            (Mode::Apply, true) => "Übernahme gespeichert, alle Paare sind gleich.",
            (Mode::Undo, true) if self.changed_rows() == 0 => "Nichts zu entfernen.",
            (Mode::Undo, true) => "Übernommene Zeilen und Werte entfernt.",
        }
    }
}

impl fmt::Display for Report {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for blocker in &self.blockers {
            writeln!(f, "Hindernis: {blocker}")?;
        }
        for pair in &self.pairs {
            writeln!(
                f,
                "{}: alt={} heimat={} neu={} geändert={} gelöscht={} ohne_quelle={} fremd_ohne_quelle={} fremd_unbekannt={} davon_ohne_quelle={} fehlt_in_neu={} zu_viel_in_neu={} gesperrte_personen={}",
                pair.table,
                pair.old_rows,
                pair.home_rows,
                pair.inserted,
                pair.updated,
                pair.deleted,
                pair.without_source,
                pair.foreign_without_source,
                pair.unknown_foreign,
                self.compared(pair.unknown_without_source),
                self.compared(pair.missing_in_new),
                pair.extra_in_new,
                pair.hidden_persons
            )?;
        }
        for fill in self
            .fills
            .iter()
            .chain((!self.cases.table.is_empty()).then_some(&self.cases))
        {
            writeln!(
                f,
                "{}: geändert={} gefüllt={} leer={} abweichend={} anders_gesetzt={}",
                fill.table,
                fill.changed,
                fill.with_guild,
                fill.without_guild,
                fill.differences,
                fill.set_by_others
            )?;
        }
        for pair in PAIRS.iter().filter(|pair| !pair.not_copied.is_empty()) {
            for column in pair.not_copied {
                writeln!(
                    f,
                    "Nicht kopiert: {}.{column}, die neue Tabelle hat keine solche Spalte",
                    pair.old
                )?;
            }
        }
        let hidden: i64 = self.pairs.iter().map(|pair| pair.hidden_persons).sum();
        if hidden > 0 {
            writeln!(
                f,
                "Achtung: {hidden} alte Zeilen betreffen Personen mit Datenschutzsperre"
            )?;
        }
        writeln!(f, "Folgt mit S4: {}", LATER.join(", "))?;
        write!(
            f,
            "Geänderte Zeilen: {}, Unterschiede: {}. {}",
            self.changed_rows(),
            self.differences(),
            self.outcome()
        )
    }
}
