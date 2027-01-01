// CRM 67 — изменённая версия today CRM, 2027-01-01.
//! Проверка и нормализация входных таблиц без подключения к базе.
use serde_json::{Map, Value};
pub type Row = Map<String, Value>;
#[path = "import/settings.rs"]
pub mod settings;
#[path = "import/sheet.rs"]
pub mod sheet;
use sheet::{slice, squash};
// Ошибка плана: остановка, как SystemExit Python-загрузчика. row — номер строки таблицы.
#[derive(Debug)]
pub struct SheetError {
    pub text: String,
    pub row: Option<i64>,
}

impl SheetError {
    pub(crate) fn new(text: String) -> Self {
        Self { text, row: None }
    }
}

pub(crate) fn js_order(v: Value) -> Value {
    match v {
        Value::Object(map) => {
            let index = |k: &str| {
                (k == "0" || (!k.starts_with('0') && k.bytes().all(|b| b.is_ascii_digit())))
                    .then(|| k.parse::<u64>().ok())
                    .flatten()
                    .filter(|n| *n < u32::MAX as u64)
            };
            let mut nums: Vec<(u64, String, Value)> = vec![];
            let mut rest = Map::new();
            for (k, v) in map {
                match index(&k) {
                    Some(n) => nums.push((n, k, js_order(v))),
                    None => {
                        rest.insert(k, js_order(v));
                    }
                }
            }
            nums.sort_by_key(|x| x.0);
            let mut out = Map::new();
            for (_, k, v) in nums {
                out.insert(k, v);
            }
            out.extend(rest);
            Value::Object(out)
        }
        Value::Array(a) => Value::Array(a.into_iter().map(js_order).collect()),
        v => v,
    }
}

pub const PLAN_ROWS: usize = 10_000;
pub const CHUNK_ROWS: usize = 500;
pub const ROW_COLUMNS: usize = 40;
pub const ALL_COLUMNS: usize = 200;
pub const CELL_CHARS: usize = 2000;
pub const COLUMN_CHARS: usize = 200;
pub const PLAN_BYTES: i64 = 30 * 1024 * 1024;
pub const LIVE_PLANS: i64 = 3;
pub const TTL_MS: i64 = 24 * 3600 * 1000;
pub const SUMMARY_TTL_MS: i64 = 7 * 24 * 3600 * 1000;

#[derive(Debug)]
pub struct PlanError {
    pub status: u16,
    pub text: String,
}

pub(crate) fn bad(text: String) -> PlanError {
    PlanError { status: 400, text }
}

// Строки агента → объекты «колонка → значение»; columns — если строки присланы списками.
pub fn normalize_rows(rows: &Value, columns: &Value) -> Result<Vec<Row>, PlanError> {
    let Some(rows) = rows.as_array() else {
        return Err(bad("rows: нужен список строк".into()));
    };
    if rows.len() > CHUNK_ROWS {
        return Err(bad(format!(
            "За один вызов можно прислать не больше {CHUNK_ROWS} строк, прислано {}: пришлите меньше строк (разумно 100–200) следующим куском",
            rows.len()
        )));
    }
    let mut names: Option<Vec<String>> = None;
    if !columns.is_null() {
        let list = columns.as_array().filter(|a| {
            !a.is_empty()
                && a.iter()
                    .all(|c| c.as_str().is_some_and(|s| !squash(s).is_empty()))
        });
        let Some(list) = list else {
            return Err(bad("columns: нужен список названий колонок".into()));
        };
        let list: Vec<String> = list
            .iter()
            .map(|c| slice(&squash(c.as_str().unwrap()), COLUMN_CHARS))
            .collect();
        let unique: std::collections::HashSet<_> = list.iter().collect();
        if unique.len() != list.len() {
            return Err(bad("columns: названия колонок повторяются".into()));
        }
        names = Some(list);
    }
    let mut out = Vec::with_capacity(rows.len());
    for (i, raw) in rows.iter().enumerate() {
        let n = i + 1;
        let mut row = Map::new();
        match raw {
            Value::Array(values) => {
                let Some(names) = &names else {
                    return Err(bad(format!(
                        "Строка {n}: строки списком значений требуют columns"
                    )));
                };
                if values.len() > names.len() {
                    return Err(bad(format!(
                        "Строка {n}: значений больше, чем колонок в columns"
                    )));
                }
                for (j, v) in values.iter().enumerate() {
                    put(&mut row, &names[j], v)?;
                }
            }
            Value::Object(map) => {
                for (k, v) in map {
                    put(&mut row, &slice(&squash(k), COLUMN_CHARS), v)?;
                }
            }
            _ => {
                return Err(bad(format!("Строка {n}: нужен объект «колонка: значение»")));
            }
        }
        // Объект JS: числовые названия колонок идут первыми.
        let Value::Object(row) = js_order(Value::Object(row)) else {
            unreachable!()
        };
        if row.len() > ROW_COLUMNS {
            return Err(bad(format!("Строка {n}: колонок больше {ROW_COLUMNS}")));
        }
        out.push(row);
    }
    Ok(out)
}

fn put(out: &mut Row, key: &str, v: &Value) -> Result<(), PlanError> {
    if key.is_empty() {
        return Ok(());
    }
    if v.is_object() || v.is_array() {
        return Err(bad(format!(
            "Колонка «{key}»: значение должно быть строкой или числом"
        )));
    }
    let text = if v.is_null() {
        String::new()
    } else {
        slice(&crate::records::values::js(v), CELL_CHARS)
    };
    out.insert(key.to_owned(), Value::String(text));
    Ok(())
}

pub const HELP: &str = r##"Загрузка таблицы в CRM: справка

Порядок работы
1. Прочитайте таблицу своим коннектором (Google Таблицы, Excel). CRM таблицу не открывает: она принимает строки от вас.
2. import_preview без plan_id: передайте kind, settings и первый кусок rows. Следующие куски: import_preview с plan_id и rows. Последний вызов с done: true. Он считает план и возвращает сводку.
3. Покажите сотруднику сводку: сколько сделок будет создано или переведено, образцы, предупреждения. План ничего не пишет.
4. import_apply с plan_id записывает всё одной транзакцией. Ответ «выполняется»: вызовите import_apply ещё раз. Повторный вызов того же плана второй раз ничего не пишет и отдаёт прежний результат.

Строки и пределы
- В плане до 10 000 строк, за один вызов до 500 (разумно 100–200: так ответ и ваш запрос короче), тело запроса до 900 КБ, в строке до 40 колонок, ячейка до 2000 знаков.
- Строки: объекты {"Колонка": "значение"} или короткий вид: columns один раз и rows списками значений в том же порядке. Заголовки таблицы пишите как есть, настройки ссылаются на них.
- У сотрудника не больше 3 живых планов. Лишний снимите: import_preview с plan_id и cancel: true. Неприменённый план живёт 24 часа, потом удаляется вместе со строками.
- Номера строк в сообщениях сквозные, с 1 (первая строка данных после заголовка).

Сценарий 1. Завести новые сделки из таблицы (kind: new_deals)
Пример первого вызова:
{"kind":"new_deals","settings":{"pipeline":"Рестораны","stages_from":"Продажи","deal_name":"{Ресторан}","stage":{"column":"Статус","map":{"написали":"Написали в холод","отказ":"Закрыто и не реализовано"},"default":"База"},"tags":["рестораны"],"company":{"name":"Юрлицо","inn":"ИНН","inn_field":"ИНН"},"contact":{"name":"Директор","phone":"Телефон","field:tg":"Telegram","match_field":"tg"},"note":["Статус","Заметка"],"skip_values":["не нашли","уточнить"]},"columns":["Ресторан","Юрлицо","ИНН","Директор","Телефон","Telegram","Статус","Заметка"],"rows":[["Ромашка Бар","ООО Ромашка","7701234567","Анна Петрова","89161234567","@anna_p","написали",""]]}
Как это читается: воронка «Рестораны»; нет такой, создаётся с этапами воронки-образца (stages_from). Название сделки собирается по шаблону из колонок, этап берётся из колонки по map. Компании находятся по ИНН (без ИНН по точному названию), контакты по Telegram, телефону или почте, сделка с тем же названием в воронке пропускается. Повторная загрузка той же таблицы ничего не меняет.
Остальные ключи settings: owner (почта ответственного, по умолчанию вы), price (колонка бюджета), deal_fields ({"свое поле сделки": "колонка"}), lost_reason, stages (список этапов новой воронки), external_id (колонка с номером сделки во внешней системе, например "ID" в выгрузке ОМА: тогда повтор узнаётся по этому номеру, а не по названию, и сделки с одинаковым названием создаются все; строки без номера сверяются по названию).

Сценарий 2. Перевести сделки по списку на этап и поставить тег (kind: update_deals)
Пример первого вызова:
{"kind":"update_deals","settings":{"find":{"deal_id":["Сделка в воронке 1","Сделка в воронке 2"],"pipelines":["Партнёры","Мероприятие"]},"check_name":"Имя","stage":"нашли тг","add_tags":["обновлено"],"contact":{"fill":{"phone":"WhatsApp","field:tg":"Telegram"}}},"columns":["Имя","Сделка в воронке 1","Сделка в воронке 2","WhatsApp","Telegram"],"rows":[["Анна","1201","1305","89161112233","@anna"]]}
Как это читается: сделки ищутся по номерам из колонок (find.deal_id), по названию (find.deal_name) или по контакту (find.contact_phone, find.contact_email, find.contact_field:<поле>); нужен ровно один способ и список воронок pipelines. check_name защищает от промаха: в названии сделки должно встретиться слово из этой колонки. Закрытые сделки пропускаются (skip_closed: false включает их). В контакт дописываются только пустые поля, заполненное остаётся. create_stage_after создаёт этап, если его нет в воронке; contact.create_name заводит контакт сделке без контакта.

Что видно и что можно
- Загрузка работает в правах сотрудника: чужие воронки, сделки, контакты и компании она не видит и не меняет. Нужной воронки или сделки нет в ответе: значит, их нет среди доступных вам.
- Создать воронку или этап, добавить вариант списка своего поля может сотрудник с правом «Воронки, этапы и поля»{pipelinesAdmin}.
- Новые контакты и компании требуют права «Загружать» в разделе контактов{contactsImport}, перевод по этапам и теги требуют права править сделки{dealsEdit}, дописать контакт требует права править контакты{contactsEdit}.
- Поля «Только из API» и поля, скрытые от роли, загрузка не заполняет. Без права видеть телефоны и почты загрузка не заполняет и не ищет по ним.
- Автоматизация воронок при загрузке не запускается: задачи «при входе на этап» не появятся. Вебхуки CRM получают события о созданных и переведённых сделках, по одному на строку.
- В ленте сделки остаётся запись «загрузка из таблицы через агента (план N)», этапы пишутся в историю этапов. Отдельной кнопки отката нет: ненужное убирают поиск дублей и теги, которые вы поставили.

Ошибки
- Ответ со статусом blocked: в плане есть ошибки с номерами строк. Исправьте настройки или таблицу и постройте новый план.
- «База изменилась после плана»: пока вы смотрели сводку, кто-то менял данные. Постройте план заново.
- «Сервер занят загрузками»: подождите минуту. «Идёт загрузка таблицы»: запись в CRM на время применения большой таблицы замирает до десятков секунд, большие загрузки лучше вести вне часов пик. План (расчёт без записи) CRM не замораживает."##;
