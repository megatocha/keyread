<p align="center"><img src="assets/logo.svg" width="96" alt=""></p>

<h1 align="center">keyread</h1>

<p align="center">Телеграм-бот, який виправляє повідомлення, набрані не в тій розкладці.</p>

<p align="center">
  <a href="https://t.me/keyreadbot"><picture><source media="(prefers-color-scheme: dark)" srcset="https://img.shields.io/badge/Telegram-@keyreadbot-0b7a5c?style=for-the-badge&logo=telegram&labelColor=262b33&logoColor=white"><img src="https://img.shields.io/badge/Telegram-@keyreadbot-0b7a5c?style=for-the-badge&logo=telegram&labelColor=e6e9ed&logoColor=1f2328" height="28" alt="Telegram: @keyreadbot"></picture></a>
  <a href="LICENSE"><picture><source media="(prefers-color-scheme: dark)" srcset="https://img.shields.io/badge/ліцензія-MIT-0b7a5c?style=for-the-badge&logo=opensourceinitiative&labelColor=262b33&logoColor=white"><img src="https://img.shields.io/badge/ліцензія-MIT-0b7a5c?style=for-the-badge&logo=opensourceinitiative&labelColor=e6e9ed&logoColor=1f2328" height="28" alt="MIT"></picture></a>
</p>

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="https://skillicons.dev/icons?i=rust,sqlite,docker,githubactions&theme=dark">
    <img src="https://skillicons.dev/icons?i=rust,sqlite,docker,githubactions&theme=light" height="40" alt="Зроблено на Rust, SQLite, Docker і GitHub Actions">
  </picture>
</p>

<p align="center"><a href="README.md">English</a> · <a href="README.ru.md">Русский</a> · <b>Українська</b></p>

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/images/hero-uk-dark.svg">
    <img src="docs/images/hero-uk-light.svg" alt="У групі Марко пише не в тій розкладці, бот замінює повідомлення на «привіт як справи»">
  </picture>
</p>

<h3 align="center"><a href="https://t.me/keyreadbot?startgroup=true&admin=delete_messages">Додати до групи</a></h3>

<p align="center"><a href="https://t.me/keyreadbot">відкрити приватний чат</a></p>

<table align="center">
  <tr>
    <td align="center" width="25%"><h3>8</h3>розкладок:<br>en ru uk de fr es it he</td>
    <td align="center" width="25%"><h3>0,2 мс</h3>на перевірку<br>повідомлення</td>
    <td align="center" width="25%"><h3>15 МБ</h3>пам’яті<br>під час роботи</td>
    <td align="center" width="25%"><h3>0</h3>інших сервісів<br>бачать повідомлення</td>
  </tr>
</table>

<sub>Пам’ять виміряно у запущеного бота, час середній для повідомлення з чотирьох слів на домашньому сервері.</sub>

## Що він робить

- У групі видаляє повідомлення в неправильній розкладці й публікує правильний текст з ім’ям автора. Відповіді, фото й підписи лишаються на місці.
- Виправляє і змішаний текст: `и z pfvtnbk` стане `и я заметил`.
- Не чіпає посилання, код і команди, а якщо не впевнений, мовчить.
- У приватному чаті перекладає все, що надішлете.
- У `/settings` кнопками налаштовуються мови й заміна, там само статистика: хто найчастіше забуває перемкнутися.

| Набрано | Малося на увазі | Розкладки |
| --- | --- | --- |
| `руддщ цщкдв` | hello world | російська → англійська |
| `ljgjvjue lzre.` | допомогу дякую | англійська → українська |
| `z pfvtnbk` | я заметил | англійська → російська |
| `yzlinder` | zylinder | англійська → німецька |

Меню й відповіді самого бота поки що російською.

## Як почати

1. [Додайте бота до групи](https://t.me/keyreadbot?startgroup=true&admin=delete_messages). Telegram запропонує зробити його адміністратором з правом видаляти повідомлення: без цього бот не бачить повідомлень і не може їх замінювати.
2. Готово. Якщо потрібен лише переклад окремим повідомленням, вимкніть «Замену» в `/settings`.

| Команда | Що робить |
| --- | --- |
| `/l текст` | Виправляє текст. Якщо відповісти `/l` на повідомлення, виправить його |
| `/settings` | Мови, заміна, статистика |
| `/on`, `/off` | Вмикає і вимикає бота в цьому чаті |

Налаштування групи змінюють лише адміністратори.

## Як це працює

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/images/keys-dark.svg">
    <img src="docs/images/keys-light.svg" alt="Шість клавіш: на них і G H B D T N, і П Р И В Е Т">
  </picture>
</p>

На кожній клавіші в кожній розкладці своя літера, тому `ghbdtn` і `привет` це ті самі шість натискань. Бот переводить текст в інші розкладки й порівнює, який варіант складається зі справжніх частих слів. Для цього в нього є частотні словники восьми мов, а для незнайомих слів типові сполучення літер. Повідомлення виправляється, лише якщо новий варіант виграє з явним відривом.

Докладніше в [CONTRIBUTING.md](CONTRIBUTING.md#how-detection-works), англійською.

## Приватність

- Текст аналізується всередині бота й нікуди, крім Telegram, не надсилається.
- У базі лежать налаштування чатів, лічильники й імена тих, кого бот виправляв, для статистики.
- Коли бот виправляє повідомлення в групі, він пише у свій лог оригінал і переклад, до 200 символів кожен, з номерами чату й користувача. @keyreadbot зберігає цей лог 60 днів, щоб знаходити хибні спрацювання. Повідомлення, які він не виправляв, до логу не потрапляють.

## Власний бот

Отримайте токен у [@BotFather](https://t.me/BotFather), потім:

```bash
git clone https://github.com/megatocha/keyread
cd keyread
cp .env.example .env   # впишіть сюди BOT_TOKEN
docker compose up -d --build
```

| Змінна | Типово | Що це |
| --- | --- | --- |
| `BOT_TOKEN` | обов’язкова | Токен від @BotFather |
| `ENABLED_LANGS` | усі | Якими мовами перекладати, через кому |
| `REPLY_TEMPLATE` | `🔄 {translation}` | Який вигляд має відповідь |
| `CONFIDENCE_THRESHOLD` | `1.0` | Що більше, то рідші й певніші виправлення |
| `DB_PATH` | `data/keyread.db` | Файл SQLite |
| `LOG_LEVEL`, `LOG_FORMAT` | `info`, `text` | З `warn` тексти повідомлень до логу не потрапляють; формат може бути `json` |
| `LOG_FILE` | порожньо | Писати лог ще й у файли, по одному на день, зберігається 60 |
| `ADMIN_IDS` | порожньо | Хто може читати лог прихованою командою `/logs` |
| `HEALTH_PORT` | `8080` | `/healthz` і `/metrics` для Prometheus, `0` вимикає |

## Ліцензія

[MIT](LICENSE). Словники взято з [FrequencyWords](https://github.com/hermitdave/FrequencyWords), їх зібрано за OpenSubtitles 2018.
