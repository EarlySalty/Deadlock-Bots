# Kritik: Entwurf 4 im Vergleich zur offiziellen Deadlock-Bildwelt

## 1. Konkrete Bildbeobachtungen (Nachweis der Sichtung)

- **`ref/draft4-desktop.png`**: Oben rechts kollidieren die weißen Navigationspunkte (`Patchnotes`, `Coaching`, `Streamer`) direkt mit den sechs hellen Deckenstrahlern des Boxrings; darunter liegt der weiße Schriftzug `ABRAMS` quer über den roten Ringseilen, während links ein sichtlich weichgezeichnetes, stark hochskaliertes Abrams-Porträt sitzt und ganz unten `Wraith` und `Yamato` allein eine siebte Rasterzeile füllen.
- **`ref/draft4-mobile.png`**: Bei 390 px kollabiert die Kopfzeile rechts zu einem einzelnen Wort `Menü` über den schrägen Ringlampen, der Schriftzug `ABRAMS` schneidet mittig über Abrams' Mantelkragen und die roten Seile, und im Filterblock hängt `Schwer` als einsames Wort auf der vierten Zeile über 15 dreispaltigen Kopfzeilen.
- **`ref/valve-oldgods.png`**: Im Kopfbereich treffen das orange-ockere Geweih des Hidden King links und die blaugrüne Zackenkrone der Archmother rechts hinter `Old Gods New Blood` aufeinander; darunter stehen sechs schmale, randlose Hochformat-Streifen (Apollo, Celeste, Graves, Rem, Silver mit Werwolf-Schatten, Venator), gefolgt von einer gerissenen Papierkante, einem gekippten roten `Street Brawl`-Streifen und Lash, der aus seinem Rahmen über drei runde Item-Medaillons (`Titanic Magazine`, `Compress Cooldown`, `Superior Duration` mit `RARE!`-Stern) springt.
- **`ref/valve-citynever.png`**: Im Titel `CITY NEVER SLEEPS` ist jeder einzelne Buchstabe mit winzigen, gemalten New-York-Gebäuden und Neonreklamen gefüllt; darunter folgen sechs leicht angeschrägte, weiß gerahmte Heldenstreifen (darunter Deadman Danny mit Daumen hoch und Baba mit Teetasse und grünem Vogel), eine gekippte rote `updated`-Marke, eine türkise gefaltete `NYC`-Broschüre mit gestrichelter Verbindungslinie zur runden `BLUE LANE`-Minimap (Stationen 1, 2, 3) und das U-Bahn-Schild `(B) BROADWAY` über der Häuserschlucht mit `Midas & Sons` und `Oracle`.
- **`ref/valve0.png`**: Das Kontaktblatt zeigt hochauflösende 2560x1440-Interieurs der Karte (unter anderem die Bibliothek `oOjt-dY7`, den `BROADWAY`-Abgang und die goldene Kuppelhalle `YmCRiw5a`), zwei dunkle Hut-Silhouetten (`CzIs76Wz`, `CpgQOHi5`), eine Marionette an einer grün leuchtenden Hand (`CfYj5oV_`) sowie die sechs neuen Helden-Splash-Karten mit drei farbigen Schlagwort-Balken am unteren Rand (etwa `BABA` mit `CACKLING / BEADY / HEXING`).
- **`ref/valve48.png`**: Auf dem zweiten Kontaktblatt stehen die plakativen Patron-Banner `ARCHMOTHER` (hellblau mit weißer Serife) und `HIDDEN KING` (gelb-ocker mit schwarzer Pinsel-Schrift) neben einer roten Straßenlaterne mit Quasten (`BVHQShdJ`), zwei korrumpierten Item-Karten (`Rapid Recharge`, `Ricochet`) und dem dunklen MVP-Banner mit `BEBOP` und `MINA`.
- **`../bgalpha.png`**: Vier Helden (Abrams, Infernus, Lady Geist, Haze) stehen jeweils links neben ihren offiziellen Siebdruck-Hintergründen (`_bg.webp`) mit Rasterpunkten, diagonalen Farbschnitten, Freiheitsstatuen-Silhouetten, dem okkulten Auge-in-der-Hand-Siegel und New-Yorker Straßennamen wie `TOMPKINS AVE`, `REID AVE` und `L'OEIL`.
- **`../../embed/ring/banner.png`**: Ein nächtlicher Boxclub: Sechs quadratische Hängelampen werfen staubige Lichtkegel auf die rechte Ecke eines Holzpfosten-Rings mit drei abgenutzten roten Seilen und heller Leinwand, während links leere dunkle Holzbänke im Schatten verschwinden.
- **`../../embed/ubahn/banner.png`**: Eine gemalte New-Yorker U-Bahn-Station der 1920er Jahre: Tiefgrüne glasierte Wandfliesen mit Zickzack-Fries links, zwei kleine warme Wandlampen neben einem vernieteten achteckigen Tunnelbogen mit Art-Deco-Schlussstein und heller Nebel über den Gleisen.

---

## 2. Warum Entwurf 4 scheitert (nach Gewicht geordnet)

1. **Keine Bildidee, nur ein generischer Header über einer nackten Datenbank-Liste.**
   Entwurf 4 klebt ein einzelnes Boxring-Banner über eine völlig leblose, tiefdunkelblaue Rasterwüste mit 44 schwebenden Köpfen. Es gibt keine visuelle Klammer, keine Raumlogik und kein Konzept für die Seite als Ganzes. Schlimmer noch: Ein fester Boxring passt zu Abrams, wirkt aber wie ein Fremdkörper, sobald man Lady Geist, Ivy, Paradox oder Baba auswählt.

2. **Sichtbar kaputt skalierte Rastergrafik im Fokus.**
   Das Abrams-Porträt links wird massiv über seine nativen 280x380 Pixel aufgeblasen. Die Brillenränder, die Zigarette und die Pinselstriche wirken verwaschen und breiig, direkt neben dem gestochen scharfen Vektor-Schriftzug `ABRAMS`. Nichts schreit schneller nach Bastelarbeit als ein unscharfes Hauptmotiv.

3. **Abgetrennte Köpfe im schwarzen Nichts.**
   Die 44 Helden schweben ohne Rahmen, ohne Farbfläche und ohne Untergrund in einem flachen `#0d121c`-Leerraum. Dunkle Figuren wie **Haze**, **Sinclair** und **Paradox** saufen darin komplett ab (bei Haze bleiben im Grunde nur zwei gelbe Augen und ein Kragen übrig). Alle 44 eigenen Kennfarben und die 4K-Siebdruck-Motive aus der API werden komplett verschenkt.

4. **Kalter SaaS-Dark-Mode statt Deadlock-Materialität.**
   Das kalte Dunkelblau-Grau des Rasters, die dünnen Text-Filterzeilen und die flache Typografie sehen genau nach generischem Tailwind-Dashboard ("Vibe Code") aus. Deadlock lebt nicht von sterilem Navy, sondern von warmem Druckerschwarz, Zeitungspapier-Creme, U-Bahn-Grün, Ziegelrot und kräftigem Siebdruck.

5. **Schwache Typografie und brüchige Hierarchie.**
   Die eigentliche Seitenüberschrift `Alle Deadlock Helden im Überblick` rutscht unter den Fold und steht in einer verspielten Comic-Schrift (`Skranji`), die mit der strengen 1920er-Jahre-Ästhetik des Spiels bricht. Die Filter wirken wie zwei ungestaltete Linkzeilen, die mobil unkontrolliert in vier Zeilen zerfallen. Zudem behandelt der Entwurf die sechs neuen Helden ohne Rollenprofil genauso wie die restlichen 38, sodass beim Anklicken schlicht Daten fehlen.

6. **Kollisionen im Kopfbereich (Desktop und Mobil).**
   Auf dem Desktop schneiden die hellen Ringlampen direkt durch die weiße Navigation und die roten Ringseile direkt durch den Fließtext. Auf Mobil überlagert der große Name `ABRAMS` direkt die Brust des Porträts.

---

## 3. Was die offiziellen Valve-Seiten besser machen

- **Druck- und Straßen-Materialität statt App-Oberfläche:** Valve denkt in 1920er-Plakaten, U-Bahn-Schildern, gerissenen Papierkanten, Rasterdruck und gekippten Stempeln (`Street Brawl`, `updated`, `(B) BROADWAY`). Warmes Tintenschwarz und Knochenweiß ersetzen steriles Tech-Grau.
- **Inszenierte Rahmen statt schwebender Ausschnitte:** Helden sitzen in scharf geschnittenen, farbigen Hochformat-Streifen mit starkem Kontrast zum Hintergrund. Kein Charakter verschwindet im Schwarz, und einzelne Elemente brechen gezielt über Kanten hinaus, um Tiefe zu erzeugen.
- **Ehrlicher Umgang mit Bildgrößen:** Große Flächen werden ausschließlich von hochauflösenden 2K/4K-Gemälden und Vektorgrafiken getragen. Kleinere Porträts bleiben in engen, gestochen scharfen Ausschnitten.
- **Rhythmus statt Endlos-Tapete:** Statt einer gleichförmigen Liste strukturiert Valve die Seite in klar getrennte visuelle Kapitel mit wechselndem Maßstab und sofort erkennbaren Ankerpunkten.
