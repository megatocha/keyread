<p align="center"><img src="assets/logo.svg" width="96" alt=""></p>

<h1 align="center">keyread <a href="https://github.com/megatocha"><picture><source media="(prefers-color-scheme: dark)" srcset=".github/leafen/title-dark.svg"><img align="right" src=".github/leafen/title-light.svg" width="20%" alt="leafen.eu" title="leafen.eu"></picture></a><picture><img align="left" src=".github/leafen/gap.svg" width="20%" alt=""></picture></h1>

<p align="center">Ein Telegram-Bot, der Nachrichten korrigiert, die im falschen Tastaturlayout getippt wurden.</p>

<p align="center">
  <a href="https://t.me/keyreadbot"><picture><source media="(prefers-color-scheme: dark)" srcset="https://img.shields.io/badge/Telegram-@keyreadbot-0b7a5c?style=for-the-badge&logo=telegram&labelColor=262b33&logoColor=white"><img src="https://img.shields.io/badge/Telegram-@keyreadbot-0b7a5c?style=for-the-badge&logo=telegram&labelColor=e6e9ed&logoColor=1f2328" height="28" alt="Telegram: @keyreadbot"></picture></a>
  <a href="LICENSE"><picture><source media="(prefers-color-scheme: dark)" srcset="https://img.shields.io/badge/Lizenz-MIT-0b7a5c?style=for-the-badge&logo=opensourceinitiative&labelColor=262b33&logoColor=white"><img src="https://img.shields.io/badge/Lizenz-MIT-0b7a5c?style=for-the-badge&logo=opensourceinitiative&labelColor=e6e9ed&logoColor=1f2328" height="28" alt="MIT"></picture></a>
</p>

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="https://skillicons.dev/icons?i=rust%2Csqlite%2Cdocker%2Cgithubactions&theme=dark">
    <img src="https://skillicons.dev/icons?i=rust,sqlite,docker,githubactions&theme=light" height="40" alt="Gebaut mit Rust, SQLite, Docker und GitHub Actions">
  </picture>
</p>

<p align="center"><a href="README.md">English</a> · <a href="README.ru.md">Русский</a> · <a href="README.uk.md">Українська</a> · <b>Deutsch</b></p>

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/images/hero-de-dark.svg">
    <img src="docs/images/hero-de-light.svg" alt="In einer Gruppe schreibt Paul im falschen Layout, der Bot ersetzt die Nachricht durch „später vielleicht“">
  </picture>
</p>

<h3 align="center"><a href="https://t.me/keyreadbot?startgroup=true&admin=delete_messages">Zu einer Gruppe hinzufügen</a></h3>

<p align="center"><a href="https://t.me/keyreadbot">privaten Chat öffnen</a></p>

<table align="center">
  <tr>
    <td align="center" width="25%"><h3>8</h3>Layouts:<br>en ru uk de fr es it he</td>
    <td align="center" width="25%"><h3>0,2 ms</h3>pro geprüfter<br>Nachricht</td>
    <td align="center" width="25%"><h3>15 MB</h3>Speicher<br>im Betrieb</td>
    <td align="center" width="25%"><h3>0</h3>andere Dienste<br>sehen Nachrichten</td>
  </tr>
</table>

<sub>Der Speicher ist am laufenden Bot gemessen, die Zeit ist der Durchschnitt für eine Nachricht aus vier Wörtern auf einem Heimserver.</sub>

## Was er macht

- In einer Gruppe löscht er die Nachricht im falschen Layout und postet den richtigen Text mit dem Namen des Autors. Antworten, Fotos und Beschriftungen bleiben erhalten.
- Er korrigiert auch gemischten Text: Aus `и z pfvtnbk` wird `и я заметил`.
- Links, Code und Befehle lässt er in Ruhe, und wenn er nicht sicher ist, schweigt er.
- Im privaten Chat korrigiert er alles, was du schickst.
- Er spricht acht Sprachen und beginnt mit der deines Telegram. Eine andere wählst du im privaten Chat in `/settings`.
- In `/settings` gibt es außerdem Knöpfe für die Zielsprachen und das Ersetzen sowie eine Statistik: Wer vergisst das Umschalten am häufigsten?

| Getippt | Gemeint | Layouts |
| --- | --- | --- |
| `bin yu sp't` | bin zu spät | Englisch → Deutsch |
| `руддщ цщкдв` | hello world | Russisch → Englisch |
| `z pfvtnbk` | я заметил | Englisch → Russisch |
| `ljgjvjue lzre.` | допомогу дякую | Englisch → Ukrainisch |

## So geht es los

1. [Füge den Bot zu einer Gruppe hinzu](https://t.me/keyreadbot?startgroup=true&admin=delete_messages). Telegram schlägt vor, ihn zum Administrator mit dem Recht zum Löschen von Nachrichten zu machen: Ohne das sieht der Bot keine Nachrichten und kann sie nicht ersetzen.
2. Fertig. Willst du nur den richtigen Text als eigene Nachricht, schalte „Ersetzen“ in `/settings` aus.

| Befehl | Was er macht |
| --- | --- |
| `/l Text` | Korrigiert den Text. Als Antwort korrigiert `/l` die Nachricht, auf die du antwortest |
| `/settings` | Sprachen, Ersetzen, Statistik |
| `/on`, `/off` | Schaltet den Bot in diesem Chat ein oder aus |

Die Einstellungen einer Gruppe können nur Administratoren ändern.

## Wie es funktioniert

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/images/keys-dark.svg">
    <img src="docs/images/keys-light.svg" alt="Sechs Tasten: G H B D T N und П Р И В Е Т auf denselben Tasten">
  </picture>
</p>

Jede Taste hat in jedem Layout einen eigenen Buchstaben, deshalb sind `ghbdtn` und `привет` dieselben sechs Tastendrücke. Der Bot überträgt den Text in die anderen Layouts und vergleicht, welche Variante aus echten, häufigen Wörtern besteht. Dafür hat er Häufigkeitswörterbücher für acht Sprachen und für unbekannte Wörter typische Buchstabenfolgen. Korrigiert wird nur, wenn die neue Variante mit klarem Abstand gewinnt.

Mehr dazu in [CONTRIBUTING.md](CONTRIBUTING.md#how-detection-works), auf Englisch.

## Datenschutz

- Der Text wird im Bot selbst ausgewertet und nirgendwohin außer zurück an Telegram geschickt.
- In der Datenbank stehen die Chat-Einstellungen, die von dir gewählte Sprache, Zähler und für die Statistik die Namen derer, die korrigiert wurden.
- Korrigiert der Bot eine Nachricht in einer Gruppe, schreibt er das Original und den korrigierten Text in sein Log, jeweils bis zu 200 Zeichen, mit Chat- und Nutzernummer. @keyreadbot bewahrt dieses Log 60 Tage auf, um falsche Korrekturen zu finden. Nachrichten, die er nicht korrigiert hat, landen nicht im Log.

## Eigener Bot

Hol dir einen Token bei [@BotFather](https://t.me/BotFather), dann:

```bash
git clone https://github.com/megatocha/keyread
cd keyread
cp .env.example .env   # hier BOT_TOKEN eintragen
docker compose up -d --build
```

Bei jedem Start füllt der Bot Befehlsmenü, Beschreibung und Kurzbeschreibung selbst in allen acht Sprachen aus. In @BotFather musst du sie nicht setzen: Deine eigenen Texte würden überschrieben.

| Variable | Standard | Bedeutung |
| --- | --- | --- |
| `BOT_TOKEN` | erforderlich | Token von @BotFather |
| `ENABLED_LANGS` | alle | In welche Sprachen korrigiert wird, mit Komma getrennt |
| `REPLY_TEMPLATE` | `🔄 {translation}` | Wie die Antwort aussieht |
| `CONFIDENCE_THRESHOLD` | `1.0` | Je höher, desto seltener und sicherer die Korrekturen |
| `DB_PATH` | `data/keyread.db` | SQLite-Datei |
| `LOG_LEVEL`, `LOG_FORMAT` | `info`, `text` | Bei `warn` landen keine Nachrichtentexte im Log; das Format kann `json` sein |
| `LOG_FILE` | leer | Log zusätzlich in Dateien schreiben, eine pro Tag, 60 werden aufbewahrt |
| `ADMIN_IDS` | leer | Wer das Log mit dem versteckten Befehl `/logs` lesen darf |
| `HEALTH_PORT` | `8080` | `/healthz` und `/metrics` für Prometheus, `0` schaltet sie aus |

## Lizenz <a href="https://github.com/megatocha"><picture><source media="(prefers-color-scheme: dark)" srcset=".github/leafen/line-dark.svg"><img align="right" src=".github/leafen/line-light.svg" height="38" alt="leafen.eu" title="leafen.eu"></picture></a>

[MIT](LICENSE). Die Wörterbücher stammen aus [FrequencyWords](https://github.com/hermitdave/FrequencyWords) und basieren auf OpenSubtitles 2018.
