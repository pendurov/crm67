# Сверка CRM 67 с today CRM

CRM 67 — изменённая версия today CRM, 2027-01-02.

## Как воспроизвести

Запустите `bash scripts/compare-crm67.sh --all` из корня репозитория с доступными в PATH Rust, Node и утилитами PostgreSQL. Для проверки одного файла укажите его путь вместо `--all`. Без параметров запускается только короткая регрессия. Для приёмки нужен полный прогон.

Эталон — сервер today CRM из коммита `13e2667`. Сервер CRM 67 и тесты в таблице соответствуют `8aa09a1`. Каждый сервер запускается отдельно. Тестовые данные готовятся средствами соответствующей СУБД. Версии используют один список из `tests/http-files.json`. Для управляемой версии в отдельных тестах проверяются свои условия, например отсутствие ручных обновлений и фоновая очистка файлов оформления.

Числа показывают, сколько проверок прошло из числа зарегистрированных в каждом файле. Совпадение требует одинаковой последовательности названий, уровней вложенности и успешных исходов. Если подготовка данных прервалась, наборы могут различаться по размеру. Ошибка в общей подготовке может сорвать десятки проверок. По этой таблице нельзя вычислять процент готовности продукта.

## Условия приёмки

- Проверить все применимые сценарии на одной ревизии без таймаутов и пропусков. Подтвердить видимость данных для владельца, сотрудника, гостя и ключей API, включая операции с чужими записями и отмену изменений.
- Перенести подготовку данных для тестов, которые напрямую создают таблицы, триггеры и индексы SQLite. Проверить планы PostgreSQL и результаты на объёмных наборах.
- Для каждого отличия управляемой версии указать причину и проверку замены. Отдельный коннектор Telegram заменён каналами Helpteo, настройка внешних ящиков заменена Почтой 67. Установку и обновления выполняет 67hosting. Старые проверки оставлены в перечне, отсутствие результата не засчитывается.
- Проверить пользовательские сценарии через интерфейс, обмен с Helpteo и Почтой 67 на тестовых подключениях и восстановление PostgreSQL из резервной копии. HTTP-тесты сами по себе эти проверки не закрывают.

## Повторная проверка на `170516d`

В короткой регрессии обе версии прошли 185 из 185 проверок в 44 файлах без пропусков. Добавлен `duplicates.test.js`. Проверены перенос связанных записей при слиянии, отмена и повторная отмена, обработка входящей заявки и сопоставление названий компаний.

Отдельный прогон PostgreSQL по трём файлам дал следующие результаты. Тест слияния входит и в короткую регрессию, поэтому складывать результаты нельзя.

Файл | Прошло | Что осталось
---|---:|---
access-canary.test.js | 1/14 | Видимость задач, ответы на запросы с ограниченными правами, API и MCP. Проверки скрытого имени мессенджера и номера компании теперь проходят, но следующие утверждения в тех же сценариях ещё падают.
duplicate-routes.test.js | 12/18 | Привязка контакта в сделке, быстрая сделка, дополнение совпавшей записи, CSV и сообщение о конфликте ИНН.
duplicates.test.js | 1/1 | Сценарий пройден на обеих версиях.

## Полный прогон на `8aa09a1`

Полностью совпали 43 из 148 файлов. Эталон прошёл 961 проверку, одну пропустил. PostgreSQL прошёл 308 проверок из 882 зарегистрированных. Из остальных 572 завершились ошибкой, одна отменена и одна пропущена. Прогон завершился с ненулевым кодом. Таймаут произошёл в `migration-routes.test.js`. Пропущен тест самостоятельной установки Telegram через Docker Compose. Таблица фиксирует состояние до последующих исправлений в работе с дублями и правами доступа.

Файл | Оригинал | PostgreSQL | Результат
---|---:|---:|---
access-canary.test.js | 14/14 | 0/14 | расхождение
access-catalog.test.js | 3/3 | 3/3 | совпало
access-declarations.test.js | 4/4 | 1/4 | расхождение
access-deny-sweep.test.js | 3/3 | 0/3 | расхождение
access-expiry.test.js | 8/8 | 8/8 | совпало
access-guest-writes.test.js | 3/3 | 3/3 | совпало
access-migrate-parity.test.js | 2/2 | 0/1 | расхождение
access-migrate.test.js | 8/8 | 0/8 | расхождение
access-mirror.test.js | 9/9 | 5/9 | расхождение
access-no-legacy.test.js | 5/5 | 4/5 | расхождение
access-own.test.js | 1/1 | 1/1 | совпало
access-policy.test.js | 1/1 | 1/1 | совпало
access-roles.test.js | 14/14 | 14/14 | совпало
access-routes.test.js | 2/2 | 1/2 | расхождение
access-scope.test.js | 11/11 | 11/11 | совпало
access-stage1.test.js | 8/8 | 4/8 | расхождение
access-stage2.test.js | 59/59 | 15/59 | расхождение
access-stage3-journal.test.js | 8/8 | 8/8 | совпало
access-stage3.test.js | 7/7 | 1/7 | расхождение
access-stage4.test.js | 30/30 | 10/30 | расхождение
access-stage5.test.js | 38/38 | 7/38 | расхождение
activity-page.test.js | 2/2 | 2/2 | совпало
api-accounts.test.js | 7/7 | 7/7 | совпало
api-contacts.test.js | 13/13 | 13/13 | совпало
api-deal-setup.test.js | 8/8 | 8/8 | совпало
api-deals.test.js | 15/15 | 15/15 | совпало
api-files.test.js | 3/3 | 3/3 | совпало
api-legacy-schema.test.js | 1/1 | 0/1 | расхождение
api-restart.test.js | 1/1 | 0/1 | расхождение
api-scope.test.js | 12/12 | 12/12 | совпало
api-search.test.js | 5/5 | 5/5 | совпало
api-tasks.test.js | 7/7 | 7/7 | совпало
api-v4-analytics.test.js | 1/1 | 0/1 | расхождение
api-v4-checklist.test.js | 8/8 | 3/8 | расхождение
api-v4-sort.test.js | 5/5 | 5/5 | совпало
api-v4-write.test.js | 1/1 | 1/1 | совпало
api-v4.test.js | 1/1 | 1/1 | совпало
attachment-preview.test.js | 1/1 | 0/1 | расхождение
auth-log.test.js | 3/3 | 0/3 | расхождение
board-plan.test.js | 1/1 | 0/1 | расхождение
clear-telegram-dialogs.test.js | 0/0 | 0/0 | нет результата
comms-accounts.test.js | 4/4 | 0/4 | расхождение
comms-actions.test.js | 28/28 | 1/28 | расхождение
comms-api.test.js | 25/25 | 9/25 | расхождение
comms-autoreply.test.js | 15/15 | 1/15 | расхождение
comms-chat-list.test.js | 9/9 | 0/9 | расхождение
comms-conv-key.test.js | 4/4 | 0/1 | расхождение
comms-db.test.js | 7/7 | 0/7 | расхождение
comms-inbox-accept.test.js | 3/3 | 2/3 | расхождение
comms-live.test.js | 12/12 | 5/12 | расхождение
comms-load.test.js | 10/10 | 0/1 | расхождение
comms-mail.test.js | 27/27 | 0/1 | расхождение
comms-mailings.test.js | 5/5 | 0/5 | расхождение
comms-recording.test.js | 17/17 | 10/17 | расхождение
comms-resolve.test.js | 16/16 | 0/16 | расхождение
comms-seen.test.js | 7/7 | 0/1 | расхождение
comms-templates.test.js | 4/4 | 4/4 | совпало
comms-thread-key.test.js | 2/2 | 0/2 | расхождение
contact-emails.test.js | 6/6 | 6/6 | совпало
contact-names.test.js | 1/1 | 0/1 | расхождение
contact-phones.test.js | 1/1 | 1/1 | совпало
csv-speed.test.js | 1/1 | 0/1 | расхождение
csv-stream.test.js | 1/1 | 0/1 | расхождение
custom-skin.test.js | 8/8 | 8/8 | совпало
db-legacy-name.test.js | 2/2 | 0/2 | расхождение
deal-card-speed.test.js | 1/1 | 0/1 | расхождение
deal-copy.test.js | 13/13 | 3/13 | расхождение
deal-fields-shown.test.js | 1/1 | 1/1 | совпало
deal-new-contact-fields.test.js | 2/2 | 0/2 | расхождение
deal-query.test.js | 1/1 | 0/1 | расхождение
donate-reminder.test.js | 3/3 | 3/3 | совпало
duplicate-guard.test.js | 12/12 | 0/12 | расхождение
duplicate-routes.test.js | 18/18 | 3/18 | расхождение
duplicates-similar-hidden.test.js | 2/2 | 2/2 | совпало
duplicates.test.js | 1/1 | 0/1 | расхождение
heavy-rows.test.js | 4/4 | 0/4 | расхождение
i18n.test.js | 5/5 | 4/5 | расхождение
image-clean.test.js | 4/4 | 3/4 | расхождение
import-external-id.test.js | 5/5 | 0/5 | расхождение
import-new-deals.test.js | 15/15 | 0/15 | расхождение
import-parity.test.js | 9/9 | 0/9 | расхождение
import-pool.test.js | 8/8 | 0/1 | расхождение
import-routes.test.js | 9/9 | 1/9 | расхождение
import-scenario.test.js | 1/1 | 0/1 | расхождение
import-update-deals.test.js | 13/13 | 0/13 | расхождение
integrations.test.js | 18/18 | 6/18 | расхождение
journal-bounds.test.js | 4/4 | 1/4 | расхождение
journal.test.js | 1/1 | 0/1 | расхождение
list-paging.test.js | 1/1 | 0/1 | расхождение
maintenance-disk.test.js | 1/1 | 0/1 | расхождение
maintenance.test.js | 1/1 | 0/1 | расхождение
mcp-communications.test.js | 7/7 | 1/7 | расхождение
mcp-copy-tools.test.js | 3/3 | 0/3 | расхождение
mcp-download.test.js | 1/1 | 1/1 | совпало
mcp-import-tools.test.js | 6/6 | 0/6 | расхождение
mcp-instructions.test.js | 5/5 | 0/5 | расхождение
mcp-protocol.test.js | 13/13 | 10/13 | расхождение
mcp-rate.test.js | 5/5 | 0/5 | расхождение
mcp-route.test.js | 14/14 | 2/14 | расхождение
mcp-tools.test.js | 3/3 | 2/3 | расхождение
merge-duplicates.test.js | 1/1 | 0/1 | расхождение
migration-amo-csv.test.js | 6/6 | 0/6 | расхождение
migration-bitrix.test.js | 2/2 | 0/2 | расхождение
migration-export.test.js | 24/24 | 1/24 | расхождение
migration-load-people.test.js | 12/12 | 0/12 | расхождение
migration-load.test.js | 16/16 | 0/16 | расхождение
migration-parity.test.js | 1/1 | 0/1 | расхождение
migration-plan.test.js | 12/12 | 0/12 | расхождение
migration-routes.test.js | 12/12 | 0/12 | расхождение
migration-runner.test.js | 23/23 | 0/1 | расхождение
password.test.js | 1/1 | 1/1 | совпало
pipeline-archive.test.js | 1/1 | 1/1 | совпало
pipeline-favorites.test.js | 1/1 | 1/1 | совпало
pipeline-groups.test.js | 1/1 | 1/1 | совпало
png-compress.test.js | 2/2 | 0/2 | расхождение
public-form.test.js | 1/1 | 0/1 | расхождение
public-url.test.js | 5/5 | 2/5 | расхождение
query-plans.test.js | 5/5 | 0/5 | расхождение
record-files.test.js | 1/1 | 1/1 | совпало
report-api.test.js | 1/1 | 0/1 | расхождение
report-memory.test.js | 1/1 | 0/1 | расхождение
report-prefs.test.js | 1/1 | 1/1 | совпало
report-screen.test.js | 1/1 | 0/1 | расхождение
report-speed.test.js | 2/2 | 0/1 | расхождение
report-tabs.test.js | 4/4 | 0/1 | расхождение
required-rules.test.js | 1/1 | 1/1 | совпало
result-hints.test.js | 2/2 | 2/2 | совпало
search-details.test.js | 7/7 | 0/7 | расхождение
search-fts-rollback.test.js | 2/2 | 0/2 | расхождение
search-name-sort.test.js | 4/4 | 0/4 | расхождение
search-typos.test.js | 4/4 | 4/4 | совпало
search-where.test.js | 4/4 | 0/4 | расхождение
search-words.test.js | 2/2 | 2/2 | совпало
security.test.js | 1/1 | 0/1 | расхождение
server-gates.test.js | 6/6 | 1/6 | расхождение
tag-colors.test.js | 1/1 | 1/1 | совпало
task-checklist.test.js | 11/11 | 11/11 | совпало
task-query.test.js | 1/1 | 0/1 | расхождение
task-reschedule.test.js | 1/1 | 1/1 | совпало
telegram-connector.test.js | 0/0 | 0/0 | нет результата
telegram-menu.test.js | 0/0 | 0/0 | нет результата
theme-route.test.js | 1/1 | 1/1 | совпало
today-features.test.js | 1/1 | 0/1 | расхождение
triggers.test.js | 1/1 | 0/1 | расхождение
undo-labels-i18n.test.js | 4/4 | 2/4 | расхождение
undo.test.js | 1/1 | 0/1 | расхождение
webhook-worker.test.js | 1/1 | 1/1 | совпало
write-gate.test.js | 3/3 | 0/1 | расхождение
