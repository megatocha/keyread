<p align="center"><img src="assets/logo.svg" width="96" alt=""></p>

<h1 align="center">keyread <a href="https://github.com/megatocha"><picture><source media="(prefers-color-scheme: dark)" srcset=".github/leafen/title-dark.svg"><img align="right" src=".github/leafen/title-light.svg" width="20%" alt="leafen.eu" title="leafen.eu"></picture></a><picture><img align="left" src=".github/leafen/gap.svg" width="20%" alt=""></picture></h1>

<p align="center">A Telegram bot that fixes messages typed in the wrong keyboard layout.</p>

<p align="center">
  <a href="https://t.me/keyreadbot"><picture><source media="(prefers-color-scheme: dark)" srcset="https://img.shields.io/badge/Telegram-@keyreadbot-0b7a5c?style=for-the-badge&logo=telegram&labelColor=262b33&logoColor=white"><img src="https://img.shields.io/badge/Telegram-@keyreadbot-0b7a5c?style=for-the-badge&logo=telegram&labelColor=e6e9ed&logoColor=1f2328" height="28" alt="Telegram: @keyreadbot"></picture></a>
  <a href="LICENSE"><picture><source media="(prefers-color-scheme: dark)" srcset="https://img.shields.io/badge/license-MIT-0b7a5c?style=for-the-badge&logo=opensourceinitiative&labelColor=262b33&logoColor=white"><img src="https://img.shields.io/badge/license-MIT-0b7a5c?style=for-the-badge&logo=opensourceinitiative&labelColor=e6e9ed&logoColor=1f2328" height="28" alt="MIT"></picture></a>
</p>

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="https://skillicons.dev/icons?i=rust%2Csqlite%2Cdocker%2Cgithubactions&theme=dark">
    <img src="https://skillicons.dev/icons?i=rust,sqlite,docker,githubactions&theme=light" height="40" alt="Built with Rust, SQLite, Docker and GitHub Actions">
  </picture>
</p>

<p align="center"><b>English</b> · <a href="README.ru.md">Русский</a> · <a href="README.uk.md">Українська</a> · <a href="README.de.md">Deutsch</a></p>

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/images/hero-en-dark.svg">
    <img src="docs/images/hero-en-light.svg" alt="In a group chat Mark sends a message in the wrong layout, the bot replaces it with “see you tonight”">
  </picture>
</p>

<h3 align="center"><a href="https://t.me/keyreadbot?startgroup=true&admin=delete_messages">Add to a group</a></h3>

<p align="center"><a href="https://t.me/keyreadbot">open a private chat</a></p>

<table align="center">
  <tr>
    <td align="center" width="25%"><h3>8</h3>layouts:<br>en ru uk de fr es it he</td>
    <td align="center" width="25%"><h3>0.2 ms</h3>to check<br>one message</td>
    <td align="center" width="25%"><h3>15 MB</h3>of memory<br>while it runs</td>
    <td align="center" width="25%"><h3>0</h3>other services<br>see your messages</td>
  </tr>
</table>

<sub>Memory is of the running bot, time is the average for a four-word message on a home server.</sub>

## What it does

- In a group it deletes the message typed in the wrong layout and posts the right text with the author's name. Replies, photos and captions stay in place.
- It fixes mixed text too: `и z pfvtnbk` becomes `и я заметил`.
- It leaves links, code and commands alone, and stays silent when it isn't sure.
- In a private chat it fixes everything you send.
- It speaks eight languages and starts with the one your Telegram uses. You can pick another in `/settings` in a private chat.
- `/settings` also has buttons for the languages it corrects, for replacing, and statistics, including who forgets to switch most often.

| Typed | Meant | Layouts |
| --- | --- | --- |
| `руддщ цщкдв` | hello world | Russian → English |
| `z pfvtnbk` | я заметил | English → Russian |
| `ljgjvjue lzre.` | допомогу дякую | English → Ukrainian |
| `yzlinder` | zylinder | English → German |

## How to start

1. [Add the bot to a group](https://t.me/keyreadbot?startgroup=true&admin=delete_messages). Telegram will ask to make it an administrator with the right to delete messages: without it the bot can't see and replace messages.
2. That's all. To only get the right text as a separate message, turn off “Replacing” in `/settings`.

| Command | What it does |
| --- | --- |
| `/l text` | Fixes the text. As a reply, `/l` fixes the message you answer |
| `/settings` | Languages, replacing, statistics |
| `/on`, `/off` | Turns the bot on or off in this chat |

Only administrators can change the settings of a group.

## How it works

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/images/keys-dark.svg">
    <img src="docs/images/keys-light.svg" alt="Six keys: G H B D T N and П Р И В Е Т on the same keys">
  </picture>
</p>

Every key has a letter in each layout, so `ghbdtn` and `привет` are the same six presses. The bot moves the text to the other layouts and compares: which version consists of real, common words? It uses frequency dictionaries of eight languages and, for words that aren't there, typical letter combinations. The message is fixed only when the new version wins by a clear margin.

More about it in [CONTRIBUTING.md](CONTRIBUTING.md#how-detection-works).

## Privacy

- Text is analyzed inside the bot and isn't sent anywhere except back to Telegram.
- The database has chat settings, the language you picked, counters, and the names of those who were corrected, for the statistics.
- When the bot corrects a message in a group, it writes the original and the corrected text to its log, up to 200 characters each, with the chat and user numbers. @keyreadbot keeps this log for 60 days to find false corrections. Messages it didn't correct are not logged.

## Run your own

Get a token from [@BotFather](https://t.me/BotFather), then:

```bash
git clone https://github.com/megatocha/keyread
cd keyread
cp .env.example .env   # put BOT_TOKEN here
docker compose up -d --build
```

At every start the bot fills in its command menu, description and short description in all eight languages, so there is no need to set them in @BotFather: your own texts would be overwritten.

| Variable | Default | What it is |
| --- | --- | --- |
| `BOT_TOKEN` | required | Token from @BotFather |
| `ENABLED_LANGS` | all | Languages to correct into, separated by commas |
| `REPLY_TEMPLATE` | `🔄 {translation}` | How the answer looks |
| `CONFIDENCE_THRESHOLD` | `1.0` | Higher means fewer, more certain corrections |
| `DB_PATH` | `data/keyread.db` | SQLite file |
| `LOG_LEVEL`, `LOG_FORMAT` | `info`, `text` | `warn` keeps message texts out of the log; the format can be `json` |
| `LOG_FILE` | empty | Also write the log to files, one a day, 60 are kept |
| `ADMIN_IDS` | empty | Who can read the log with the hidden `/logs` command |
| `HEALTH_PORT` | `8080` | `/healthz` and Prometheus `/metrics`, `0` turns them off |

## License <a href="https://github.com/megatocha"><picture><source media="(prefers-color-scheme: dark)" srcset=".github/leafen/line-dark.svg"><img align="right" src=".github/leafen/line-light.svg" height="38" alt="leafen.eu" title="leafen.eu"></picture></a>

[MIT](LICENSE). The dictionaries come from [FrequencyWords](https://github.com/hermitdave/FrequencyWords), built on OpenSubtitles 2018.
