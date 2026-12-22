#![allow(dead_code)]
//! Английский язык. Весь интерфейс написан по-русски; при выводе на экран фразы заменяются
//! по таблице (сначала длинные). Заменяется фраза целиком, только если рядом нет других русских букв.

use std::borrow::Cow;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;

static EN: AtomicBool = AtomicBool::new(false);

pub fn set_english(on: bool) {
    EN.store(on, Ordering::Relaxed);
}

/// Язык из настроек: "ru", "en" или пусто — как в Windows.
pub fn init(lang: &str) {
    set_english(match lang {
        "en" => true,
        "ru" => false,
        _ => !system_is_russian(),
    });
}

pub fn english() -> bool {
    EN.load(Ordering::Relaxed)
}

/// Язык Windows — русский (или близкий: украинский, белорусский, казахский…)?
pub fn system_is_russian() -> bool {
    let id = unsafe { windows_sys::Win32::Globalization::GetUserDefaultUILanguage() } & 0x3ff;
    matches!(id, 0x19 | 0x22 | 0x23 | 0x3f | 0x40 | 0x43 | 0x28 | 0x42 | 0x2b | 0x37)
}

/// Перевести строку для вывода (если включён английский).
pub fn tr(s: &str) -> Cow<'_, str> {
    if !english() || !s.chars().any(is_cyr) {
        return Cow::Borrowed(s);
    }
    let table = TABLE.get_or_init(|| {
        let mut v: Vec<(&'static str, &'static str)> = PAIRS.to_vec();
        v.sort_by(|a, b| b.0.chars().count().cmp(&a.0.chars().count()));
        v
    });
    let mut out = s.to_string();
    for (ru, en) in table {
        if out.contains(ru) {
            out = replace_whole(&out, ru, en);
            if !out.chars().any(is_cyr) {
                break;
            }
        }
    }
    Cow::Owned(out)
}

static TABLE: OnceLock<Vec<(&'static str, &'static str)>> = OnceLock::new();

fn is_cyr(c: char) -> bool {
    ('\u{0400}'..='\u{04ff}').contains(&c)
}

fn replace_whole(s: &str, from: &str, to: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find(from) {
        let before = rest[..i].chars().next_back();
        let after = rest[i + from.len()..].chars().next();
        let edge_ok = |c: Option<char>, inner: Option<char>| {
            // граница слова нужна, только если сама фраза с этой стороны начинается/кончается буквой
            !(inner.map_or(false, is_cyr) && c.map_or(false, is_cyr))
        };
        if edge_ok(before, from.chars().next()) && edge_ok(after, from.chars().next_back()) {
            out.push_str(&rest[..i]);
            out.push_str(to);
        } else {
            out.push_str(&rest[..i + from.len()]);
        }
        rest = &rest[i + from.len()..];
    }
    out.push_str(rest);
    out
}

const PAIRS: &[(&str, &str)] = &[
    // ---- главное окно (страницы) и zapret
    ("Показывать сразу при запуске NetMeter (иначе — по сочетанию клавиш)", "Show right after NetMeter starts (otherwise — by hotkey)"),
    ("Показать / скрыть оверлей:", "Show / hide overlay:"),
    ("Zapret Desk обновлён — перезапусти его, чтобы включилась новая версия.", "Zapret Desk updated — restart it to use the new version."),
    ("Zapret Desk обновлён.", "Zapret Desk updated."), ("Обновляю Zapret Desk…", "Updating Zapret Desk…"),
    ("Есть новая версия Zapret Desk:", "New Zapret Desk version:"), ("Не удалось обновить:", "Update failed:"),
    ("Обновить Zapret Desk", "Update Zapret Desk"),
    ("С Новым годом", "Happy New Year"), ("Зима", "Winter"), ("Весна", "Spring"), ("Лето", "Summer"), ("Осень", "Autumn"),
    ("Zapret Desk — Discord и YouTube без блокировок", "Zapret Desk — Discord and YouTube unblocked"),
    ("Программа для обхода блокировок и замедления Discord и YouTube (для России).", "An app that bypasses Discord and YouTube blocking and throttling (for Russia)."),
    ("Внутри — проверенные сборки zapret: Flowseal zapret-discord-youtube и bol-van zapret.", "Uses proven zapret builds: Flowseal zapret-discord-youtube and bol-van zapret."),
    ("Сама обновляется с GitHub, включается одной кнопкой и сидит в трее.", "Updates itself from GitHub, turns on with one button and lives in the tray."),
    ("NetMeter показывает на виджете, работает ли обход.", "NetMeter shows on the widget whether the bypass is running."),
    ("Скачать в один клик", "Download in one click"), ("Уже есть — указать, где лежит…", "Already have it — choose where…"),
    ("Файл появится на рабочем столе. Для работы обхода Windows спросит права администратора.", "The file will appear on your desktop. Windows will ask for admin rights for the bypass."),
    ("Не удалось скачать:", "Download failed:"), ("Готово — Zapret Desk на рабочем столе.", "Done — Zapret Desk is on your desktop."),
    ("Zapret Desk открыт — показать", "Zapret Desk is open — show"), ("Проверить Discord и YouTube", "Check Discord and YouTube"),
    ("Указать другой…", "Choose another…"), ("На виджете", "On the widget"),
    ("Показывать zapret на панели задач (справа от трафика)", "Show zapret on the taskbar (right of traffic)"), ("Вид:", "Look:"),
    ("Плашка zapret + Discord и YouTube", "zapret badge + Discord and YouTube"), ("Только плашка Z", "Just the Z badge"),
    ("Zapret — работает ли обход блокировок (отдельно справа)", "Zapret — is the bypass running (separately on the right)"),
    ("Плашка зелёная — обход работает, жёлтая — работает, но Discord или YouTube не открывается, красная — выключен. Точки: открывается ли Discord (DS) и YouTube (YT).", "Green badge — bypass on, yellow — on but Discord or YouTube won't open, red — off. Dots: whether Discord (DS) and YouTube (YT) open."),
    ("Прятать, когда обход выключен", "Hide when the bypass is off"),
    ("Z зелёный — обход работает, жёлтый — работает, но Discord или YouTube не открывается, красный — выключен.", "Green Z — bypass is on, yellow — on but Discord or YouTube won't open, red — off."),
    ("не открывается", "not reachable"), ("открывается", "reachable"), ("проверяю…", "checking…"),
    ("Закрыть NetMeter полностью?\nВиджет пропадёт с панели задач до следующего запуска.", "Close NetMeter completely?\nThe widget will disappear from the taskbar until the next start."),
    ("Обход блокировок работает (winws запущен).", "Bypass is running (winws started)."),
    ("Обход блокировок выключен (winws не запущен).", "Bypass is off (winws not running)."),
    ("Zapret Desk не найден — укажите, где он лежит.", "Zapret Desk not found — choose where it is."),
    ("Zapret Desk уже открыт — показать", "Zapret Desk is open — show"), ("Открыть Zapret Desk", "Open Zapret Desk"),
    ("Указать Zapret Desk…", "Choose Zapret Desk…"), ("Показывать на виджете (Z)", "Show on widget (Z)"),
    ("Запрет (Z) — работает ли обход блокировок zapret", "Zapret (Z) — is the zapret bypass running"),
    ("Тема меняет пейзаж в шапке, а интерфейс — его палитру и детали.", "The theme sets the landscape, and the interface sets its colors and details."),
    // ---- единицы
    ("Кбит/с", "Kbps"), ("Мбит/с", "Mbps"), ("Гбит/с", "Gbps"), ("бит/с", "bps"),
    ("КБ/с", "KB/s"), ("МБ/с", "MB/s"), ("ГБ/с", "GB/s"), ("Б/с", "B/s"),
    ("КБ", "KB"), ("МБ", "MB"), ("ГБ", "GB"), ("ТБ", "TB"), ("Б", "B"), ("мс", "ms"), ("Гц", "Hz"),
    ("сек", "s"), ("дн.", "days"), ("мин", "min"), ("сред", "avg"), ("макс.", "max"), ("макс", "max"),
    // ---- регионы
    ("Стокгольм 2", "Stockholm 2"), ("Стокгольм", "Stockholm"), ("Франкфурт", "Frankfurt"), ("Варшава", "Warsaw"),
    ("Вена", "Vienna"), ("Амстердам", "Amsterdam"), ("Лондон", "London"), ("Париж", "Paris"), ("Мадрид", "Madrid"),
    ("Хельсинки", "Helsinki"), ("Стамбул", "Istanbul"), ("Дубай", "Dubai"),
    // ---- виджет, меню
    ("нет ответа", "no reply"), ("нет пинга", "no ping"), ("Статистика и графики", "Statistics & charts"),
    ("Тест скорости", "Speed test"), ("Пинг до…", "Ping to…"), ("Пинг до", "Ping to"),
    ("Авто — до сервера, где сейчас играешь", "Auto — to the server you're playing on"),
    ("Ищу сервер GTA 5 по трафику игры…", "Looking for the GTA 5 server in game traffic…"),
    ("GTA 5 запущена. Жду подключения к игровому серверу.", "GTA 5 is running. Waiting for a server connection."),
    ("игровой трафик прекратился", "game traffic stopped"),
    ("Найти сервер GTA 5 RP…", "Find GTA 5 RP server…"), ("Свой адрес…", "Custom address…"), ("Свой адрес", "Custom address"),
    ("Пинг на виджете", "Ping on widget"), ("FPS и пинг в играх", "FPS & ping in games"),
    ("FPS и пинг поверх игр — по Ctrl + Alt", "FPS & ping over games — Ctrl + Alt"),
    ("FPS и пинг поверх игр", "FPS & ping over games"), ("FPS и пинг", "FPS & ping"),
    ("Показывать", "Show"), ("показать / скрыть", "show / hide"), ("Только FPS", "FPS only"), ("Только пинг", "Ping only"),
    ("Где на экране:", "Position:"), ("Где на экране", "Position"), ("Размер:", "Size:"), ("Размер", "Size"),
    ("Сменить сочетание клавиш…", "Change hotkey…"), ("Все настройки оверлея…", "All overlay settings…"),
    ("Настройки…", "Settings…"), ("Инструменты", "Tools"), ("Выход", "Exit"),
    ("Слева сверху", "Top left"), ("По центру сверху", "Top center"), ("Справа сверху", "Top right"),
    ("Слева снизу", "Bottom left"), ("Справа снизу", "Bottom right"), ("Сверху", "Top"),
    ("Перетащить мышкой…", "Drag with mouse…"), ("Сбросить кэш DNS", "Flush DNS cache"),
    ("Скопировать внешний IP", "Copy external IP"), ("Параметры сети Windows", "Windows network settings"),
    ("Сетевые подключения", "Network connections"), ("Открыть папку с настройками", "Open settings folder"),
    ("Кэш DNS очищен.", "DNS cache flushed."), ("Не удалось очистить кэш DNS.", "Couldn't flush DNS cache."),
    ("Не удалось узнать внешний IP.", "Couldn't get external IP."), ("Внешний IP скопирован:", "External IP copied:"),
    ("Скорость сети, пинг и FPS", "Network speed, ping and FPS"), ("сейчас:", "now:"),
    ("NetMeter уже запущен — скорее всего, старая версия.", "NetMeter is already running — probably an old version."),
    ("Закрой её: правой кнопкой по виджету → «Выход», и запусти снова.", "Close it: right-click the widget → “Exit”, then start again."),
    ("NetMeter столкнулся с ошибкой и закроется.", "NetMeter hit an error and will close."),
    ("Подробности — в", "Details in"),
    ("Перезапустить NetMeter с правами администратора сейчас?", "Restart NetMeter as administrator now?"),
    ("Перезапустить NetMeter от имени администратора сейчас?", "Restart NetMeter as administrator now?"),
    ("Запрос прав при автозапуске включается отдельно в разделе «Система».", "Enable the startup permission prompt separately in System."),
    ("Чтобы находить сервер игры, NetMeter должен смотреть сетевой трафик игры — Windows разрешает это только с правами администратора.",
     "To find the game server NetMeter has to watch the game's network traffic — Windows only allows that with administrator rights."),
    ("(Настройки → «Запускать от имени администратора» включится.)", "(Settings → “Run as administrator” will be turned on.)"),
    ("Новогодняя ❄", "New Year ❄"), ("Зимняя", "Winter"), ("Весенняя", "Spring"), ("Летняя", "Summer"),
    ("Осенняя", "Autumn"), ("Классическая", "Classic"), ("Светлая", "Light"),
    // ---- настройки
    ("NetMeter — настройки", "NetMeter — settings"), ("Виджет", "Widget"), ("Пинг", "Ping"), ("Оверлей", "Overlay"),
    ("Оформление", "Appearance"), ("Система", "System"), ("Готово!", "Done!"), ("Готово", "Done"),
    ("Что показывать на панели задач", "What to show on the taskbar"), ("Что показывать:", "What to show:"),
    ("Скорость загрузки ↓ и отдачи ↑ видна всегда.", "Download ↓ and upload ↑ speed are always shown."),
    ("Пинг (●) — до сервера, выбранного во вкладке «Пинг»", "Ping (●) — to the server chosen on the “Ping” tab"),
    ("Трафик Σ:", "Traffic Σ:"), ("за сегодня", "today"), ("за месяц", "this month"),
    ("Скорость показывать в:", "Show speed in:"), ("Мбит/с (как у провайдера)", "Mbps (like your ISP)"),
    ("МБ/с (мегабайты)", "MB/s (megabytes)"), ("Лимит трафика в месяц, ГБ (0 — без лимита):", "Monthly traffic limit, GB (0 — no limit):"),
    ("Лимит трафика в месяц", "Monthly traffic limit"), ("Лимит трафика", "Traffic limit"),
    ("Когда трафик за месяц подходит к лимиту, Σ на виджете становится оранжевым, а потом красным.",
     "As monthly traffic nears the limit, Σ on the widget turns orange, then red."),
    ("Своё значение…", "Custom value…"), ("Своё…", "Custom…"), ("Сейчас:", "Now:"),
    ("Виджет можно двигать мышкой вдоль панели задач.", "You can drag the widget along the taskbar."),
    ("Вернуть виджет на место", "Reset widget position"), ("Прятать виджет, когда игра на весь экран", "Hide the widget when a game is fullscreen"),
    ("Автоматически — до сервера игры, когда начинается катка", "Automatically — to the game server when a match starts"),
    ("Серверы CS2 (когда не в игре):", "CS2 servers (when not in a game):"), ("Свои адреса:", "Custom addresses:"),
    ("Подогнать под CS2…", "Match CS2…"), ("авто", "auto"),
    ("Показывать оверлей в играх", "Show overlay in games"), ("Показать / скрыть в игре:", "Show / hide in game:"),
    ("Изменить сочетание…", "Change hotkey…"),
    ("Через RTSS — для игр в «эксклюзивном» полноэкранном режиме", "Via RTSS — for games in exclusive fullscreen"),
    ("Для FPS нужен запуск от имени администратора.", "FPS needs NetMeter to run as administrator."),
    ("Счётчику FPS нужны права администратора.", "The FPS counter needs administrator rights."),
    ("Тема", "Theme"), ("Выбрать по текущей дате", "Pick by current date"),
    ("Ярлык на рабочем столе (иконка меняется вместе с темой)", "Desktop shortcut (icon follows the theme)"),
    ("Запуск", "Startup"), ("Запускать вместе с Windows", "Start with Windows"),
    ("Запускать от имени администратора", "Run as administrator"),
    ("Запрашивать права при автозапуске", "Ask for administrator rights at startup"),
    ("Автозапуск с правами администратора настроен в Планировщике Windows.", "Windows Task Scheduler is configured to start NetMeter as administrator."),
    ("Потребуется подтверждение UAC. Журнал Windows доступен и без прав администратора.", "A UAC prompt will appear. Windows usage history works without administrator rights."),
    ("Журнал Windows доступен и без прав администратора.", "Windows usage history works without administrator rights."),
    ("Права нужны для FPS, автопинга и учёта NetMeter в реальном времени.", "FPS, auto ping and live tracking require administrator rights."),
    ("Чтобы находить сервер игры, нужны права администратора (Windows иначе не даёт смотреть сетевой трафик игры).",
     "Finding the game server needs administrator rights (otherwise Windows won't let us see the game's traffic)."),
    ("Данные", "Data"), ("Своё место ✓ — перетащить ещё раз", "Custom spot ✓ — drag again"), ("Нет", "None"),
    ("Без лимита", "No limit"),
    // ---- статистика
    ("NetMeter — статистика", "NetMeter — statistics"), ("Сегодня", "Today"), ("Вчера", "Yesterday"),
    ("Этот месяц", "This month"), ("Прошлый месяц", "Last month"), ("За всё время", "All time"), ("Всего", "Total"),
    ("↓ Загружено", "↓ Downloaded"), ("↑ Отдано", "↑ Uploaded"), ("По дням — 14 дней", "By day — 14 days"),
    ("Трафик", "Traffic"), ("Скорость", "Speed"), ("Сеть", "Network"), ("последние 2 минуты", "last 2 minutes"),
    ("последние 300 замеров", "last 300 samples"), ("пик сегодня", "today's peak"), ("джиттер", "jitter"), ("потери", "loss"),
    ("Лимит на месяц не задан", "No monthly limit set"), ("Лимит:", "Limit:"), ("до конца месяца", "until month end"),
    ("из", "of"), ("изменить", "change"), ("копировать", "copy"), ("Адаптер:", "Adapter:"), ("канал", "link"),
    ("Внешний IP:", "External IP:"), ("Локальный IP:", "Local IP:"), ("Сбросить DNS", "Flush DNS"),
    ("Сбросить статистику", "Reset statistics"), ("Закрыть NetMeter", "Quit NetMeter"),
    ("Удалить всю статистику трафика, включая данные по программам?", "Delete all traffic statistics, including per-app usage?"), ("Это нельзя отменить.", "This can't be undone."),
    ("Серверы CS2 (релеи Valve) — клик, чтобы выбрать", "CS2 servers (Valve relays) — click to choose"),
    ("Через Cloudflare, ~15 сек", "Via Cloudflare, ~15 s"), ("в Мбит/с", "in Mbps"), ("в МБ/с", "in MB/s"),
    ("Загрузка…", "Download…"), ("Отдача…", "Upload…"), ("Пинг…", "Ping…"), ("Ошибка", "Error"),
    ("сервер теста недоступен", "test server unavailable"), ("нет", "none"),
    ("Трафик по программам", "Traffic by app"), ("по программам", "by app"), ("Программа", "App"),
    ("Пока нет данных — NetMeter считает трафик программ с момента запуска.", "No data yet — NetMeter counts per-app traffic since it started."),
    ("Для учёта NetMeter в реальном времени нужны права администратора.", "Per-app tracking is off. Administrator rights required."),
    ("Сбор прерван. Повторный запуск через несколько секунд.", "Tracking stopped. Retrying in a few seconds."),
    ("Запустить от администратора", "Run as administrator"),
    ("Для сбора трафика в реальном времени нужны права администратора.", "Live traffic tracking requires administrator rights."),
    ("Журнал Windows", "Windows history"), ("Учёт NetMeter", "NetMeter tracking"),
    ("Всего", "Total"), ("Получено", "Received"), ("Отправлено", "Sent"),
    ("Программы", "Apps"), ("Получено программами", "Received by apps"), ("Отправлено программами", "Sent by apps"),
    ("Журнал Windows пока недоступен. Показаны замеры NetMeter.", "Windows history is currently unavailable. Showing NetMeter data."),
    ("Сетевая карта · получено", "Network adapter · received"), ("отправлено", "sent"),
    ("Осталось без подписи программы", "No app name recorded"), ("В доли не входит.", "Excluded from percentages."),
    ("За этот период нет записей с именами программ.", "No apps recorded in this period."),
    ("Доли среди программ по данным Windows. Журнал обновляется с задержкой.", "Share by app according to Windows. History updates with a delay."),
    ("Доли среди программ за время работы счётчика NetMeter.", "Share by app while NetMeter was tracking."),
    ("Steam при выборе маршрута", "Steam at route selection"), ("В оверлее — текущая оценка по релею.", "The overlay shows a current relay-based estimate."),
    ("остальное", "other"), ("за день", "per day"),
    // ---- оверлей
    ("FPS: нужен админ", "FPS: needs admin"), ("админ", "admin"), ("выключен", "off"), ("запускается", "starting"),
    ("не запустился", "failed to start"), ("нет PresentMon.exe", "PresentMon.exe missing"), ("остановился", "stopped"),
    ("работает", "running"), ("нужны права администратора", "administrator rights needed"),
    ("нужен запуск от имени администратора", "needs to run as administrator"),
    ("Сочетание для оверлея", "Overlay hotkey"), ("Зажми новое сочетание клавиш и отпусти.", "Hold the new key combination and release."),
    ("Например Ctrl + Alt или Alt + F1.", "For example Ctrl + Alt or Alt + F1."),
    ("Одной клавиши Ctrl/Shift/Alt мало — добавь ещё одну.", "A single Ctrl/Shift/Alt isn't enough — add another key."),
    ("Перетащи оверлей мышкой в нужное место и отпусти — положение сохранится.", "Drag the overlay where you want it and release — the position is saved."),
    ("Пробел", "Space"), ("Сохранить", "Save"), ("Отмена", "Cancel"), ("Закрыть", "Close"),
    ("Оверлей включён — поверх игр.", "Overlay is on — over games."), ("Показать / скрыть:", "Show / hide:"),
    ("Сменить сочетание:", "Change hotkey:"), ("ПКМ", "Right-click"), ("Сочетание клавиш…", "Hotkey…"),
    ("RTSS не установлен — оверлей будет встроенный.", "RTSS isn't installed — the built-in overlay will be used."),
    ("Для счётчика FPS (и для клавиш в играх, запущенных от администратора) NetMeter нужно запускать от имени администратора. Перезапустить сейчас?",
     "The FPS counter (and hotkeys in games run as admin) need NetMeter to run as administrator. Restart now?"),
    // ---- автопинг / поиск сервера
    ("релей", "relay"), ("до сервера", "to server"), ("игра закрыта", "game closed"), ("катка закончилась", "match ended"),
    ("выбран адрес вручную — автопинг ждёт следующую игру", "address chosen manually — auto ping waits for the next game"),
    ("для точного пинга в CS2 добавь -condebug в параметры запуска игры", "for exact CS2 ping add -condebug to the game's launch options"),
    ("сервер", "server"), ("не отвечает на пинг", "doesn't answer ping"), ("не удалось послушать трафик:", "couldn't watch traffic:"),
    ("Сервер игры — GTA 5 / RAGE MP", "Game server — GTA 5 / RAGE MP"), ("Сервер игры", "Game server"),
    ("Искать", "Search"), ("Ищу…", "Searching…"), ("пакетов", "packets"), ("пинг закрыт", "ping blocked"), ("сайт", "website"),
    ("Слушаю сетевой трафик игры 6 секунд… Не выходи с сервера.", "Listening to the game's traffic for 6 seconds… Don't leave the server."),
    ("Игра не запущена: не нашёл GTA5.exe / RAGE MP. Зайди на сервер и нажми «Искать».", "Game isn't running: GTA5.exe / RAGE MP not found. Join a server and press “Search”."),
    ("Удалить все свои адреса из списка?", "Remove all custom addresses from the list?"),
    ("Название:", "Name:"), ("Как назвать (например NOVA RP):", "Name (e.g. NOVA RP):"), ("Впиши адрес.", "Enter an address."),
    ("Адрес сервера — IP или сайт, можно с портом (например 185.71.66.10:22005 или mirage.novarp.ru:22005):",
     "Server address — IP or host, port optional (e.g. 185.71.66.10:22005 or mirage.novarp.ru:22005):"),
    ("Теперь пинг считается до", "Ping is now measured to"), ("Подогнать пинг под CS2", "Match ping to CS2"),
    ("Пинг в CS2", "Ping in CS2"), ("Замер NetMeter", "NetMeter reading"), ("Регион", "Region"),
    ("Сбросить поправки", "Reset corrections"), ("Поправки сохранены:", "Corrections saved:"), ("Ничего не изменено.", "Nothing changed."),
    ("Поправки сброшены. Показан измеренный пинг до релея.", "Corrections reset. Showing measured relay ping."),
    ("Нужно число, например 100 или 0.5", "Enter a number, e.g. 100 or 0.5"), ("Монитор ресурсов", "Resource Monitor"),
    ("Пропущено (нет замера или не число):", "Skipped (no reading or not a number):"),
    // ---- установщик
    ("Установка NetMeter", "Install NetMeter"), ("Удаление NetMeter", "Uninstall NetMeter"), ("установка", "setup"),
    ("удаление", "uninstall"), ("версия", "version"), ("Небольшой виджет на панели задач рядом с часами. Он показывает:",
     "A small taskbar widget next to the clock. It shows:"),
    ("скорость загрузки и отдачи в реальном времени", "live download and upload speed"),
    ("пинг до серверов CS2, GTA 5 RP и любых своих адресов", "ping to CS2 servers, GTA 5 RP and any address you add"),
    ("сколько трафика ушло за день и за месяц", "traffic used today and this month"),
    ("Папка установки:", "Install folder:"), ("Обзор…", "Browse…"), ("Далее  →", "Next  →"), ("←  Назад", "←  Back"),
    ("Что сделать при установке", "Setup options"), ("Ярлык на рабочем столе", "Desktop shortcut"),
    ("Ярлык в меню «Пуск»", "Start menu shortcut"), ("Запустить NetMeter после установки", "Launch NetMeter after setup"),
    ("Будет установлено в:", "Will be installed to:"), ("Установить", "Install"), ("Установка…", "Installing…"),
    ("Удаление…", "Uninstalling…"), ("NetMeter установлен ✓", "NetMeter installed ✓"), ("NetMeter удалён", "NetMeter removed"),
    ("Виджет появится на панели задач рядом с часами. Нажми на него правой кнопкой мыши — там все настройки: пинг до CS2 и NOVA, оверлей с FPS, темы оформления.",
     "The widget appears on the taskbar next to the clock. Right-click it for all settings: CS2 and NOVA ping, FPS overlay, themes."),
    ("Не получилось установить", "Installation failed"), ("Не получилось удалить", "Uninstall failed"), ("Повторить", "Retry"),
    ("Закрой NetMeter (ПКМ по виджету → «Выход») и попробуй ещё раз. Если NetMeter был запущен от имени администратора — запусти установщик тоже от имени администратора.",
     "Close NetMeter (right-click the widget → “Exit”) and try again. If NetMeter was run as administrator, run the installer as administrator too."),
    ("Удалить NetMeter?", "Uninstall NetMeter?"), ("Удалить", "Uninstall"),
    ("Оставить статистику трафика и настройки (пригодятся, если поставишь снова)", "Keep traffic statistics and settings (useful if you reinstall)"),
    ("Спасибо, что пользовался! Статистика и настройки сохранены — при повторной установке всё вернётся.",
     "Thanks for using NetMeter! Statistics and settings are kept and will come back if you reinstall."),
    ("Спасибо, что пользовался!", "Thanks for using NetMeter!"), ("Удалить программу можно в «Параметры → Приложения».", "You can uninstall it in Settings → Apps."),
    ("Куда установить NetMeter", "Where to install NetMeter"), ("Папка программы:", "Program folder:"),
    ("Закрываю запущенный NetMeter…", "Closing running NetMeter…"), ("Закрываю NetMeter…", "Closing NetMeter…"),
    ("Копирую файлы…", "Copying files…"), ("Копирую программу удаления…", "Copying uninstaller…"), ("Создаю ярлыки…", "Creating shortcuts…"),
    ("Настраиваю автозапуск…", "Setting up autostart…"), ("Регистрирую в «Приложениях» Windows…", "Registering in Windows Apps…"),
    ("Убираю автозапуск…", "Removing autostart…"), ("Удаляю ярлыки…", "Removing shortcuts…"),
    ("Удаляю запись из «Приложений»…", "Removing from Apps…"), ("Удаляю файлы…", "Deleting files…"),
    ("Обновляю NetMeter…", "Updating NetMeter…"),
    // ---- новое: темы, язык, перенос, обновления, второй монитор
    ("Язык", "Language"),
    ("Перенос настроек", "Move settings"), ("Сохранить настройки в файл…", "Export settings to file…"),
    ("Загрузить настройки из файла…", "Import settings from file…"),
    ("Настройки и статистика трафика сохраняются в один файл — его можно перенести на другой ПК.",
     "Settings and traffic statistics go into one file you can move to another PC."),
    ("Настройки сохранены в файл:", "Settings exported to:"), ("Настройки загружены. NetMeter перезапустится.", "Settings imported. NetMeter will restart."),
    ("Это не файл настроек NetMeter.", "This is not a NetMeter settings file."), ("Не удалось сохранить файл:", "Couldn't save the file:"),
    ("Не удалось прочитать файл:", "Couldn't read the file:"),
    ("Заменить текущие настройки и статистику данными из файла?", "Replace current settings and statistics with the file's data?"),
    ("Обновления", "Updates"), ("Проверять обновления на GitHub", "Check for updates on GitHub"), ("Проверить сейчас", "Check now"),
    ("Проверяю…", "Checking…"), ("Установлена последняя версия", "You have the latest version"),
    ("Доступна новая версия", "New version available"), ("Обновить", "Update"), ("Скачиваю…", "Downloading…"),
    ("Не удалось проверить обновления:", "Couldn't check for updates:"), ("Не удалось скачать обновление:", "Couldn't download the update:"),
    ("Что нового", "What's new"), ("Позже", "Later"), ("Обновление NetMeter", "NetMeter update"),
    ("Обновить NetMeter…", "Update NetMeter…"), ("Проверить обновления", "Check for updates"),
    ("Виджет на втором мониторе", "Widget on second monitor"), ("Виджет на всех мониторах с панелью задач", "Widget on every monitor with a taskbar"),
    ("регион Valve", "Valve region"), ("пинг", "ping"), ("не удалось открыть сессию ETW", "couldn't open ETW session"),
    ("ошибка ETW", "ETW error"), ("Настройки", "Settings"),
    ("Если скачал установщик RTSS (RTSSSetup…exe) — запусти его один раз, дальше NetMeter сам будет им пользоваться.",
     "If you downloaded the RTSS installer (RTSSSetup…exe), run it once — NetMeter will use it from then on."),
    ("UDP-трафик игры не найден. Убедись, что ты стоишь на сервере (не в меню), и нажми «Искать» ещё раз. Адреса Cloudflare и порт 443 — это не сервер.",
     "No UDP traffic from the game. Make sure you're on a server (not in the menu) and press “Search” again. Cloudflare addresses and port 443 are not the server."),
    ("Для поиска UDP-сервера нужны права администратора: ПКМ → Настройки → «Запускать от имени администратора». Пока ищу только TCP…",
     "Finding a UDP server needs administrator rights: right-click → Settings → “Run as administrator”. Searching TCP only for now…"),
    ("Зайди в игру на сервер (например NOVA RP) и нажми «Искать». Программа покажет, к каким адресам подключена игра. Нажми на нужный — пинг будет считаться до него.",
     "Join a server in the game (e.g. NOVA RP) and press “Search”. NetMeter shows which addresses the game is connected to. Click one to measure ping to it."),
    ("Подключений игры не найдено. Убедись, что ты на сервере, и нажми «Искать» ещё раз. Если всё равно пусто — открой «Монитор ресурсов» → Сеть → Сетевая активность, найди GTA5.exe, посмотри адрес и впиши его через «Свой адрес…».",
     "No game connections found. Make sure you're on a server and press “Search” again. If it's still empty, open Resource Monitor → Network → Network Activity, find GTA5.exe, note the address and enter it via “Custom address…”."),
    ("Сервер игры — строка UDP с наибольшим числом пакетов (отмечена ★). Адреса Cloudflare и порт 443 — это сайты/меню, не сервер. Нажми на нужную строку.",
     "The game server is the UDP row with the most packets (marked ★). Cloudflare addresses and port 443 are websites/menus, not the server. Click the row you need."),
    ("Стиль виджета:", "Widget style:"), ("Обычный", "Standard"), ("Неон", "Neon"), ("Минимализм", "Minimal"),
    ("Крупный", "Large"), ("Шрифт…", "Font…"), ("Цвет цифр…", "Number color…"), ("Сбросить шрифт и цвет", "Reset font and color"),
    ("1% low — насколько сильны просадки FPS", "1% low — how bad FPS drops are"),
    ("Видеокарта: загрузка и температура", "GPU: load and temperature"), ("Процессор: загрузка и температура", "CPU: load and temperature"),
    ("Видеопамять и оперативная память", "Video memory and RAM"),
    ("Температуру процессора Windows не отдаёт — её покажет, если запущен HWiNFO (с «Shared Memory Support») или LibreHardwareMonitor (с «Remote Web Server»).",
     "Windows doesn't expose CPU temperature — it's shown when HWiNFO (with Shared Memory Support) or LibreHardwareMonitor (with Remote Web Server) is running."),
    ("График в оверлее:", "Overlay graph:"), ("Стиль оверлея:", "Overlay style:"), ("Обводка", "Outline"),
    ("Плашка", "Panel"), ("Тень", "Shadow"), ("Прозрачность:", "Opacity:"),
    ("Кто в моей сети", "Who's on my network"), ("Следить за сетью и сообщать о новых устройствах", "Watch the network and alert about new devices"),
    ("Открыть список устройств", "Open device list"), ("Новое устройство в сети", "New device on the network"),
    ("В сети новое устройство", "A new device joined the network"),
    ("Если это не твоё устройство — смени пароль Wi-Fi в настройках роутера.", "If it's not yours, change the Wi-Fi password in your router settings."),
    ("Это моё", "It's mine"), ("Открыть список", "Open list"), ("Имя устройства", "Device name"),
    ("Это моё устройство (не оповещать)", "This is my device (no alerts)"), ("Забыть устройство", "Forget device"),
    ("Ищу устройства…", "Looking for devices…"), ("Проверено", "Checked"),
    ("мин назад · нажми на устройство, чтобы дать имя", "min ago · click a device to name it"),
    ("Устройства не найдены.", "No devices found."), ("Сейчас в сети:", "Online now:"), ("моё", "mine"),
    ("Роутер", "Router"), ("Этот ПК", "This PC"), ("Телефон или планшет (скрытый MAC)", "Phone or tablet (private MAC)"),
    ("Неизвестное устройство", "Unknown device"), ("в сети", "online"), ("был", "seen"), ("мин назад", "min ago"),
    ("ч назад", "h ago"), ("дн назад", "days ago"), ("нет подключения к сети", "no network connection"),
    ("Другая версия NetMeter", "Other NetMeter version"), ("Другая версия (откат)…", "Other version (rollback)…"),
    ("Если новая версия работает хуже — поставь прошлую. Настройки и статистика сохранятся.", "If a new version works worse, install a previous one. Settings and statistics are kept."),
    ("Загружаю список версий…", "Loading versions…"), ("установлена", "installed"), ("Версий на GitHub пока нет.", "No versions on GitHub yet."),
    ("Установить версию", "Install version"),
    ("Интерфейс", "Interface"), ("Как выглядят окна NetMeter: статистика, настройки, меню.", "How NetMeter windows look: statistics, settings, menu."),
    ("Графит", "Graphite"), ("Светлый", "Light"), ("Терминал", "Terminal"),
    ("Тема меняет значок на виджете и иконку. Цвета окон задаёт интерфейс выше.", "The theme changes the widget symbol and icon. Window colors come from the interface above."),
    ("Инструменты", "Tools"), ("Раньше были в меню по правому клику.", "These used to be in the right-click menu."),
    ("кто сколько скачал", "who downloaded how much"), ("устройства домашнего Wi-Fi", "devices on your home Wi-Fi"),
    ("если сайты не открываются", "if websites don't open"), ("сразу в буфер обмена", "straight to clipboard"),
    ("системные настройки", "system settings"), ("адаптеры", "adapters"), ("Другое:", "Other:"),
    ("Меню по правому клику", "Right-click menu"), ("Меню по правому клику, как раньше (без него правый клик открывает главное окно)", "Right-click menu as before (otherwise right-click opens the main window)"), ("Обзор", "Overview"), ("Кто в сети", "Network devices"), ("изменить лимит", "change limit"), ("Загрузка ↓", "Download ↓"), ("Отдача ↑", "Upload ↑"), ("Трафик Σ", "Traffic Σ"), ("Пинг — последние 300 замеров", "Ping — last 300 samples"), ("Скорость — последние 2 минуты", "Speed — last 2 minutes"), ("↓ загрузка · ↑ отдача", "↓ download · ↑ upload"), ("Трафик по программам · сегодня", "Traffic by app · today"), ("лимит на месяц не задан", "no monthly limit set"), ("Месяц", "Month"), ("версия", "version"),
    ("⚙ Настройки…", "⚙ Settings…"), ("⚙ Настройки", "⚙ Settings"), ("через Cloudflare, ~15 сек", "via Cloudflare, ~15 s"),
    ("установленная версия", "installed version"), ("NetMeter обновлён до", "NetMeter updated to"), ("было:", "was:"), ("Отлично", "Great"), ("Обновить NetMeter до", "Update NetMeter to"), ("Русский", "Русский"), ("Все файлы", "All files"),
    ("Службы Windows", "Windows services"), ("Windows (система)", "Windows (system)"), ("Защитник Windows", "Windows Defender"),
    ("Яндекс Браузер", "Yandex Browser"), ("Steam (браузер)", "Steam (browser)"),
];
