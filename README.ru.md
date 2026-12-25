<p align="center"><img src="assets/logo.svg" width="96" alt=""></p>

<h1 align="center">keyread <a href="https://github.com/megatocha"><picture><source media="(prefers-color-scheme: dark)" srcset=".github/leafen/title-dark.svg"><img align="right" src=".github/leafen/title-light.svg" width="20%" alt="leafen.eu" title="leafen.eu"></picture></a><picture><img align="left" src=".github/leafen/gap.svg" width="20%" alt=""></picture></h1>

<p align="center">Телеграм-бот, который исправляет сообщения, набранные не в той раскладке.</p>

<p align="center">
  <a href="https://t.me/keyreadbot"><picture><source media="(prefers-color-scheme: dark)" srcset="https://img.shields.io/badge/Telegram-@keyreadbot-0b7a5c?style=for-the-badge&logo=telegram&labelColor=262b33&logoColor=white"><img src="https://img.shields.io/badge/Telegram-@keyreadbot-0b7a5c?style=for-the-badge&logo=telegram&labelColor=e6e9ed&logoColor=1f2328" height="28" alt="Telegram: @keyreadbot"></picture></a>
  <a href="LICENSE"><picture><source media="(prefers-color-scheme: dark)" srcset="https://img.shields.io/badge/лицензия-MIT-0b7a5c?style=for-the-badge&logo=opensourceinitiative&labelColor=262b33&logoColor=white"><img src="https://img.shields.io/badge/лицензия-MIT-0b7a5c?style=for-the-badge&logo=opensourceinitiative&labelColor=e6e9ed&logoColor=1f2328" height="28" alt="MIT"></picture></a>
</p>

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="https://skillicons.dev/icons?i=rust%2Csqlite%2Cdocker%2Cgithubactions&theme=dark">
    <img src="https://skillicons.dev/icons?i=rust,sqlite,docker,githubactions&theme=light" height="40" alt="Сделано на Rust, SQLite, Docker и GitHub Actions">
  </picture>
</p>

<p align="center"><a href="README.md">English</a> · <b>Русский</b> · <a href="README.uk.md">Українська</a> · <a href="README.de.md">Deutsch</a></p>

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/images/hero-ru-dark.svg">
    <img src="docs/images/hero-ru-light.svg" alt="В группе Марк пишет не в той раскладке, бот заменяет сообщение на «завтра в семь»">
  </picture>
</p>

<h3 align="center"><a href="https://t.me/keyreadbot?startgroup=true&admin=delete_messages">Добавить в группу</a></h3>

<p align="center"><a href="https://t.me/keyreadbot">открыть личку с ботом</a></p>

<table align="center">
  <tr>
    <td align="center" width="25%"><h3>8</h3>раскладок:<br>en ru uk de fr es it he</td>
    <td align="center" width="25%"><h3>0,2 мс</h3>на проверку<br>сообщения</td>
    <td align="center" width="25%"><h3>15 МБ</h3>памяти<br>во время работы</td>
    <td align="center" width="25%"><h3>0</h3>других сервисов<br>видят сообщения</td>
  </tr>
</table>

<sub>Память измерена у работающего бота, время среднее для сообщения из четырёх слов на домашнем сервере.</sub>

## Что он делает

- В группе удаляет сообщение в неверной раскладке и публикует правильный текст с именем автора. Ответы, фото и подписи остаются на месте.
- Исправляет и смешанный текст: `и z pfvtnbk` станет `и я заметил`.
- Не трогает ссылки, код и команды, а если не уверен, молчит.
- В личке исправляет всё, что пришлёте.
- Говорит на восьми языках и начинает с языка вашего Telegram. Другой можно выбрать в `/settings` в личке.
- Там же, в `/settings`, кнопками настраиваются языки исправления и замена, есть и статистика: кто чаще всех забывает переключиться.

| Набрано | Имелось в виду | Раскладки |
| --- | --- | --- |
| `руддщ цщкдв` | hello world | русская → английская |
| `z pfvtnbk` | я заметил | английская → русская |
| `ljgjvjue lzre.` | допомогу дякую | английская → украинская |
| `yzlinder` | zylinder | английская → немецкая |

## Как начать

1. [Добавьте бота в группу](https://t.me/keyreadbot?startgroup=true&admin=delete_messages). Telegram предложит сделать его администратором с правом удалять сообщения: без этого бот не видит сообщения и не может их заменять.
2. Готово. Если нужен только правильный текст отдельным сообщением, выключите «Замену» в `/settings`.

| Команда | Что делает |
| --- | --- |
| `/l текст` | Исправляет текст. Если ответить `/l` на сообщение, исправит его |
| `/settings` | Языки, замена, статистика |
| `/on`, `/off` | Включает и выключает бота в этом чате |

Настройки группы меняют только администраторы.

## Как это работает

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/images/keys-dark.svg">
    <img src="docs/images/keys-light.svg" alt="Шесть клавиш: на них и G H B D T N, и П Р И В Е Т">
  </picture>
</p>

На каждой клавише в каждой раскладке своя буква, поэтому `ghbdtn` и `привет` это одни и те же шесть нажатий. Бот переводит текст в другие раскладки и сравнивает, какой вариант состоит из настоящих частых слов. Для этого у него есть частотные словари восьми языков, а для незнакомых слов типичные сочетания букв. Сообщение исправляется, только если новый вариант выигрывает с явным отрывом.

Подробнее в [CONTRIBUTING.md](CONTRIBUTING.md#how-detection-works), на английском.

## Приватность

- Текст разбирается внутри бота и никуда, кроме Telegram, не отправляется.
- В базе лежат настройки чатов, выбранный вами язык, счётчики и имена тех, кого бот исправлял, для статистики.
- Когда бот исправляет сообщение в группе, он пишет в свой лог оригинал и исправленный текст, до 200 символов каждый, с номерами чата и пользователя. @keyreadbot хранит этот лог 60 дней, чтобы находить ложные срабатывания. Сообщения, которые он не исправлял, в лог не попадают.

## Свой бот

Получите токен у [@BotFather](https://t.me/BotFather), затем:

```bash
git clone https://github.com/megatocha/keyread
cd keyread
cp .env.example .env   # впишите сюда BOT_TOKEN
docker compose up -d --build
```

При каждом запуске бот сам заполняет меню команд, описание и короткое описание на всех восьми языках. Задавать их в @BotFather не нужно: ваши тексты будут перезаписаны.

| Переменная | По умолчанию | Что это |
| --- | --- | --- |
| `BOT_TOKEN` | обязательна | Токен от @BotFather |
| `ENABLED_LANGS` | все | На какие языки исправлять, через запятую |
| `REPLY_TEMPLATE` | `🔄 {translation}` | Как выглядит ответ |
| `CONFIDENCE_THRESHOLD` | `1.0` | Чем больше, тем реже и увереннее исправления |
| `DB_PATH` | `data/keyread.db` | Файл SQLite |
| `LOG_LEVEL`, `LOG_FORMAT` | `info`, `text` | При `warn` тексты сообщений в лог не попадают; формат может быть `json` |
| `LOG_FILE` | пусто | Писать лог ещё и в файлы, по одному на день, хранится 60 |
| `ADMIN_IDS` | пусто | Кто может читать лог скрытой командой `/logs` |
| `HEALTH_PORT` | `8080` | `/healthz` и `/metrics` для Prometheus, `0` выключает |

## Лицензия <a href="https://github.com/megatocha"><picture><source media="(prefers-color-scheme: dark)" srcset=".github/leafen/line-dark.svg"><img align="right" src=".github/leafen/line-light.svg" height="38" alt="leafen.eu" title="leafen.eu"></picture></a>

[MIT](LICENSE). Словари взяты из [FrequencyWords](https://github.com/hermitdave/FrequencyWords), они собраны по OpenSubtitles 2018.
