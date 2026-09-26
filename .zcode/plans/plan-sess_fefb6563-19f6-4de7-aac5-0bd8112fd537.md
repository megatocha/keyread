# keyread — Telegram-бот «не переключил раскладку» (Rust, прод-уровень)

## Вердикт сравнения подходов
**Взято из вашего подхода (ядро детекции):**
- **Двусторонний тест отношения правдоподобий** `P(S_conv) > P(S_orig)·θ` — принципиально лучше моего одностороннего скоринга: гасит и ложные срабатывания (исходник уже осмысленный), и пропуски (пара незнакомых слов в кандидате).
- **Частотный скоринг в log-пространстве** (Zipf), а не бинарное «есть/нет в словаре»: частые слова весят больше, 1–2 редких слова не убивают гипотезу.
- **symspell (0.5.2, активен, MIT)** — точный + fuzzy (edit-distance ≤1) поиск по частотному словарю: терпит опечатки *поверх* неверной раскладки, чего мой точный матчинг не умел. Формат словарей FrequencyWords («слово частота») совпадает с форматом SymSpell — нулевая конвертация.
- **N-граммный backoff** для слов вне словаря: char 3–4-граммные модели языка дают правдоподобную оценку сленгу/редким словам вместо жёсткого «пропуска».

**Отброшено — lingua.** Наша задача — не open-set language ID: скрипт ввода точно задаёт кандидатов по кодпоинтам, решение принимается между двумя *известными* языками. Этот сигнал полностью покрывают symspell + n-граммы на том же корпусе; lingua добавил бы ~15–25 МБ моделей, долгую сборку и некалиброванные «уверенности» (отношение θ поверх эвристики), при этом его слабое место — ровно наш случай (1–3 слова). Оставляю трейт `LanguageScorer`: если тюнинг покажет пробелы, lingua подключается как второй арбитр без переписывания пайплайна.

**Осталось из моего плана (инфраструктура бота):** фильтры мусора, mixed-скрипты, восстановление регистра, per-chat настройки в SQLite, команды, reply без уведомления, Docker, health/metrics, тесты.

**Бонус из вашей матрицы гипотез:** вместо N² пар «QWERTY↔ЙЦУКЕН» — по одной таблице клавиш на раскладку (us, ru, uk, de, fr, es, it, he), пары порождаются композицией. Бесплатно покрывает Latin↔Latin срывы (us↔de QWERTZ, us↔fr AZERTY) и Cyrillic↔Cyrillic (ru↔uk).

## Стек
- teloxide **0.17** (`rustls`, `ctrlc_handler`, `macros`) — **long polling**, throttle-адаптер; tokio.
- **symspell 0.5** (fuzzy-словарь), sqlx 0.8 (sqlite, WAL), axum 0.8 (`/healthz`, `/metrics` — Prometheus-текст), tracing/tracing-subscriber (env-filter, опц. JSON), dotenvy, thiserror/anyhow.
- Словари: hermitdave/FrequencyWords (OpenSubtitles 2018), top-50k на язык, встроены `include_str!`; n-граммные модели **строятся в рантайме из тех же словарей** (единый источник данных, без build-скриптов), старт ~десятки мс.

## Структура
```
keyread/
├── Cargo.toml, Dockerfile, docker-compose.yml, .dockerignore, .gitignore, .env.example
├── dictionaries/{en,ru,uk,de,fr,es,it,he}.txt   # "слово частота", top-50k
├── scripts/fetch-dicts.sh                        # скачивание/чистка словарей
├── .github/workflows/ci.yml                      # fmt + clippy + test (+ docker build)
└── src/
    ├── main.rs, config.rs, state.rs, health.rs
    ├── layouts/          # таблицы клавиш per-layout + порождение пар + тесты
    ├── dictionary.rs     # встраивание словарей, Symspell-реестр, нормализация
    ├── detection.rs      # пайплайн гипотез, log-правдоподобие, ворота, mixed-скрипты
    ├── scorer.rs         # LanguageScorer: SymSpell (freq, fuzzy≤1) + n-gram backoff
    ├── storage.rs        # sqlx: chat_settings (enabled, langs), миграции
    └── bot/              # dispatcher, команды /start /help /on /off /status /lang
```

## Ядро детекции
1. **Фильтры:** команды, URL/email/@mentions/#хэштеги, <2 букв, доминируют цифры, сообщения ботов, edits.
2. **Скрипт ввода** (по кодпоинтам) → активные раскладки; гипотезы: все пары (active → intended ≠ active).
3. **S_conv** — посимвольная замена по таблицам с сохранением регистра; **оценка:** `score = Σ log P(слово)` — SymSpell (точное/fuzzy-1 совпадение → Zipf-частота), OOV → 3–4-граммная модель; `score_orig = max` по исходным языкам активной раскладки.
4. **Решение:** лучшая пара по `Δ = score_conv − score_orig`; срабатывание при `Δ > log θ` (θ из конфига, откалиброван тестами) **и** жёстких воротах (≥2 словарных слова, или 1 слово длиной ≥4; доля букв ≥ порога).
5. **Mixed-текст** («я z pfvtnbk»): целевой язык — по доминирующему скрипту, чинятся только слова не того скрипта, тот же критерий Δ.
6. **Ответ:** reply на сообщение, `disable_notification=true`, `allow_sending_without_reply`, шаблон из конфига (по умолчанию `🔄 {translation}`).

## Тесты (калибровка θ)
Позитивы: `z pfvtnbk`→`я забыл`, `ghbdtn`→`привет`, `руддщ`→`hello`, `vj;yj kbnm`→`можешь кинуть`, опечатка+срыв, mixed, ru↔uk, us↔de. Негативы: обычный en/ru текст, `ok`, `lol`, `2+2=4`, ссылки, имена, украинский текст не должен триггерить ru-пару. Отдельные тесты на каждую таблицу раскладки.

## Docker и эксплуатация
- Multi-stage: `rust:alpine` (musl-статика) → `alpine` + `ca-certificates`, non-root, `HEALTHCHECK` на `/healthz`.
- compose: volume `/data` (SQLite), `restart: unless-stopped`, `env_file`.
- Env: `BOT_TOKEN`, `LOG_LEVEL`, `LOG_FORMAT`, `DB_PATH`, `ENABLED_LANGS`, `REPLY_TEMPLATE`, `CONFIDENCE_THRESHOLD`, `HEALTH_PORT`.
- README (RU): **BotFather → /setprivacy → Disable** (обязателен для групп) или права админа; переменные; запуск.

## Порядок выполнения
1. Установить rustup/stable; проверить установленный вами Docker (если daemon доступен — в конце `docker build`).
2. Скачать словари FrequencyWords, почистить, встроить.
3. Каркас: Cargo.toml, config, logging, health, metrics.
4. Таблицы раскладок + scorer (SymSpell + n-граммы) + движок — с калибровочными тестами.
5. SQLite-хранилище, обработчики и команды teloxide.
6. `cargo fmt && cargo clippy -D warnings && cargo test` — до нуля замечаний.
7. Dockerfile/compose/CI/README; `docker build` при доступном daemon.