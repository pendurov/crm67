// CRM 67 — изменённая версия today CRM, 2027-01-01.
import { execFileSync, spawn } from 'node:child_process';
import { randomBytes } from 'node:crypto';
import { existsSync, mkdtempSync, rmSync } from 'node:fs';
import { setTimeout as delay } from 'node:timers/promises';
import { serverBinary } from './server-bin.mjs';
import { freePort } from './free-port.mjs';

// Private directory, Unix socket only. Never inherit a production database or owner.
async function demo(adminName) {
  if (!existsSync('dist/index.html')) throw new Error('Сначала соберите интерфейс: npm run build');
  const binary = serverBinary();
  const port = await freePort();
  const innerUrl = 'http://127.0.0.1:' + port;
  const work = mkdtempSync('/tmp/crm67-demo-');
  const env = { PATH: process.env.PATH, HOME: work, LANG: 'C' };
  const db = work + '/db';
  let child,
    started = false,
    stopping = false;
  const ctl = (...args) => execFileSync('pg_ctl', ['-D', db, '-w', ...args], { env });
  function cleanup() {
    if (started) ctl('-m', 'fast', 'stop');
    rmSync(work, { recursive: true, force: true });
  }
  async function stop() {
    stopping = true;
    if (child && child.exitCode === null && !child.signalCode) {
      const exited = new Promise(resolve => child.once('exit', resolve));
      child.kill();
      await exited;
    }
    process.off('exit', cleanup);
    cleanup();
  }
  process.once('exit', cleanup);
  function abortStartup() {
    child?.kill();
    process.exit(0);
  }
  const signals = ['SIGINT', 'SIGTERM'];
  for (const signal of signals) process.once(signal, abortStartup);
  let session = '';

  async function call(path, method = 'GET', payload) {
    const res = await fetch(`${innerUrl}/api${path}`, {
      method,
      headers: { 'Content-Type': 'application/json', Cookie: session },
      body: payload ? JSON.stringify(payload) : undefined,
    });
    const setCookie = res.headers.get('set-cookie');
    if (setCookie) session = setCookie.split(';')[0];
    if (!res.ok) throw new Error(`${method} ${path}: ${res.status} ${await res.text()}`);
    return res.json();
  }

  // ---------- вымышленные данные ----------

  const DEMO_PASSWORD = randomBytes(24).toString('hex');
  const DAY = 86400000;

  const COMPANIES = [
    'Вектор Диджитал',
    'Норд Студио',
    'Городские сервисы',
    'Новая Линия',
    'Альфа Лаб',
    'Пиксель Про',
    'Точка Роста',
    'Меридиан',
    'Бизнес Платформа',
    'Техно Сфера',
    'Зелёный Дом',
    'Квант Медиа',
    'Северный Проект',
    'Форма Групп',
    'Авангард ИТ',
    'Креатив Парк',
    'Старт Консалт',
    'Белый Квадрат',
  ];
  const FIRST_NAMES = [
    'Мария',
    'Алексей',
    'Елена',
    'Дмитрий',
    'Ольга',
    'Павел',
    'Наталья',
    'Игорь',
    'Дарья',
    'Сергей',
    'Анна',
    'Роман',
    'Ирина',
    'Андрей',
    'Светлана',
    'Артём',
    'Татьяна',
    'Максим',
  ];
  const LAST_NAMES = [
    'Иванова',
    'Петров',
    'Соколова',
    'Орлов',
    'Кузнецова',
    'Миронов',
    'Беляева',
    'Фёдоров',
    'Зайцева',
    'Волков',
    'Морозова',
    'Громов',
    'Сидорова',
    'Смирнов',
    'Новикова',
    'Егоров',
    'Лебедева',
    'Борисов',
  ];
  const POSITIONS = ['Генеральный директор', 'Маркетинг-директор', 'Руководитель продаж'];
  const CONTACT_TAGS = ['ЛПР', 'Маркетинг', 'Продажи'];
  const COMPANY_TAGS = ['Ключевой клиент', 'Партнёр', '', ''];
  const DEAL_NAMES = [
    'Внедрение системы продаж',
    'Аудит лидогенерации',
    'Новая воронка заявок',
    'Пилот AI-ассистента',
    'Автоматизация CRM',
    'Исследование рынка',
    'Outbound-кампания',
    'Обновление сайта',
    'Контент-система',
    'Настройка аналитики',
    'Интеграция заявок',
    'Программа партнёров',
    'Пакет маркетинга',
    'Серия встреч',
    'Тестовый запуск',
    'Рост конверсии',
    'Обработка обращений',
    'Стратегическая сессия',
  ];
  const DEAL_SOURCES = ['Сайт', 'Рекомендация', 'Вебинар', 'Исходящий'];
  const DEAL_TAGS = ['Приоритет, Пилот', 'Тёплый лид', 'Партнёр'];
  const PROJECT_TYPES = ['Консалтинг', 'Автоматизация', 'Аналитика'];
  const TASK_TITLES = ['Обсудить условия', 'Отправить предложение', 'Провести демонстрацию'];
  const EXTRA_TASK_TITLES = [
    'Уточнить сроки',
    'Подготовить расчёт',
    'Отправить кейсы',
    'Согласовать встречу',
    'Проверить договор',
    'Обсудить пилот',
    'Позвонить клиенту',
    'Вернуться с предложением',
  ];
  // чек-листы трёх демо-задач (ключ — номер задачи в цикле), done — сколько первых пунктов отмечено
  const CHECKLISTS = {
    1: {
      items: [
        'Собрать расчёт по тарифам',
        'Согласовать скидку с руководителем',
        'Приложить кейсы',
        'Отправить письмо клиенту',
      ],
      done: 2,
    },
    2: {
      items: ['Проверить доступ к демо-стенду', 'Подготовить сценарий показа', 'Пригласить технического специалиста'],
      done: 1,
    },
    3: {
      items: [
        'Уточнить бюджет',
        'Выяснить, кто принимает решение',
        'Назвать сроки запуска',
        'Договориться о следующем звонке',
        'Записать итоги в сделку',
      ],
      done: 0,
    },
  };

  const pick = (list, i) => list[i % list.length];
  const two = n => String(n).padStart(2, '0');

  // ---------- шаги наполнения ----------

  async function createTeam() {
    const admin = await call('/setup', 'POST', {
      name: adminName,
      email: 'admin@demo.example',
      password: DEMO_PASSWORD,
    });
    const managerRole = (await call('/roles')).find(role => role.builtin === 'manager').id;
    await call('/settings', 'PATCH', { name: 'Демо CRM' });
    const group = await call('/user-groups', 'POST', { name: 'Отдел продаж' });
    const addUser = (name, email) =>
      call('/users', 'POST', { name, email, password: DEMO_PASSWORD, role_id: managerRole, group_id: group.id });
    const anna = await addUser('Анна Сергеева', 'anna@demo.example');
    const ilya = await addUser('Илья Морозов', 'ilya@demo.example');
    return { admin, team: [anna, ilya] };
  }

  // компании и по одному контакту в каждой; владельцы чередуются между сотрудниками
  async function createDirectory(team) {
    const pairs = [];
    for (const [i, name] of COMPANIES.entries()) {
      const n = i + 1;
      const owner = i % 2 ? team[0] : team[1];
      const company = await call('/companies', 'POST', {
        name,
        owner_id: owner.id,
        website: `https://company-${n}.example`,
        phone: `+7 000 100-00-${two(n)}`,
        email: `hello@company-${n}.example`,
        tags: pick(COMPANY_TAGS, i),
      });
      const contact = await call('/contacts', 'POST', {
        name: `${FIRST_NAMES[i]} ${LAST_NAMES[i]}`,
        company_id: company.id,
        owner_id: owner.id,
        position: pick(POSITIONS, i),
        phone: `+7 000 000-00-${two(n)}`,
        email: `person-${n}@demo.example`,
        tags: pick(CONTACT_TAGS, i),
      });
      pairs.push({ company, contact });
    }
    return { companies: pairs.map(pair => pair.company), contacts: pairs.map(pair => pair.contact) };
  }

  async function createDeals({ team, companies, contacts, stages }) {
    const active = stages.filter(s => s.kind === 'active');
    const deals = [];
    for (const [i, name] of DEAL_NAMES.entries())
      deals.push(
        await call('/deals', 'POST', {
          name,
          stage_id: pick(active, i).id,
          company_id: companies[i].id,
          contact_id: contacts[i].id,
          owner_id: (i % 2 ? team[0] : team[1]).id,
          price: 35000 + i * 8500,
          source: pick(DEAL_SOURCES, i),
          tags: pick(DEAL_TAGS, i),
        }),
      );

    const typeField = await call('/custom-fields', 'POST', {
      entity_type: 'deal',
      name: 'Тип проекта',
      field_type: 'select',
      options: PROJECT_TYPES,
    });
    for (const [i, deal] of deals.entries())
      await call(`/custom-fields/${typeField.id}/values/${deal.id}`, 'PUT', { value: pick(PROJECT_TYPES, i) });

    await call('/deals', 'POST', {
      name: 'Продолжение проекта',
      stage_id: active[2].id,
      company_id: companies[0].id,
      contact_id: contacts[0].id,
      owner_id: team[1].id,
      price: 98000,
      source: 'Повторное обращение',
      tags: 'Повторная сделка',
    });
    await call(`/deals/${deals[0].id}`, 'PATCH', { contact_ids: [contacts[0].id, contacts[1].id] });
    await call(`/deals/${deals[14].id}`, 'PATCH', { stage_id: stages.find(s => s.kind === 'won').id });
    await call(`/deals/${deals[15].id}`, 'PATCH', {
      stage_id: stages.find(s => s.kind === 'lost').id,
      loss_reason: 'Дорого',
    });
    return deals;
  }

  async function createTasks({ team, deals }) {
    for (let i = 0; i < 9; i++) {
      const allDay = i === 5;
      const due = new Date(Date.now() + (i - 2) * DAY);
      if (allDay) due.setHours(23, 59, 0, 0);
      const meeting = i % 3 === 2;
      const checklist = CHECKLISTS[i];
      const task = await call('/tasks', 'POST', {
        title: pick(TASK_TITLES, i),
        task_type: meeting ? 'Встреча' : i % 3 === 1 ? 'Письмо' : 'Связаться',
        deal_id: deals[i].id,
        owner_id: (i % 2 ? team[0] : team[1]).id,
        due_at: due.toISOString(),
        duration_minutes: meeting && !allDay ? 30 : 0,
        all_day: allDay,
        checklist: checklist?.items,
      });
      if (checklist?.done) {
        const { items } = await call(`/tasks/${task.id}/checklist`);
        for (const item of items.slice(0, checklist.done))
          await call(`/tasks/${task.id}/checklist/${item.id}`, 'PATCH', { done: true });
      }
      if (i === 0)
        await call(`/tasks/${task.id}`, 'PATCH', {
          completed: true,
          result: 'Клиент подтвердил интерес, договорились подготовить расчёт.',
        });
    }

    // дополнительные задачи: завтра по получасовой сетке, пять рабочих дней со следующего понедельника, пять дней через два месяца
    const now = new Date();
    const at = (monthShift, day, hour) => new Date(now.getFullYear(), now.getMonth() + monthShift, day, hour);
    const tomorrow = at(0, now.getDate() + 1, 10);
    const nextMonday = at(0, now.getDate() + ((8 - now.getDay()) % 7 || 7), 10);
    const later = at(2, 3, 10);
    const slots = [
      ...Array.from({ length: 10 }, (_, k) => new Date(tomorrow.getTime() + k * 30 * 60000)),
      ...Array.from({ length: 5 }, (_, k) => new Date(nextMonday.getTime() + k * DAY)),
      ...Array.from({ length: 5 }, (_, k) => new Date(later.getTime() + k * DAY)),
    ];
    for (const [i, slot] of slots.entries()) {
      const meeting = i % 5 === 3;
      await call('/tasks', 'POST', {
        title: pick(EXTRA_TASK_TITLES, i),
        task_type: meeting ? 'Встреча' : 'Связаться',
        deal_id: deals[(i + 3) % deals.length].id,
        owner_id: team[i % 2].id,
        due_at: slot.toISOString(),
        duration_minutes: meeting ? 30 : 0,
      });
    }
  }

  async function createHistory({ deals, companies, pipeline }) {
    const dealPath = `/deals/${deals[0].id}`;
    const focus = `/deals/${deals[16].id}`;
    await call(`${dealPath}/notes`, 'POST', { body: 'Демо-заметка: обсудили задачи и согласовали следующий шаг.' });
    const pinned = await call(`${focus}/notes`, 'POST', {
      body: 'Перед встречей отправить клиенту обновлённое коммерческое предложение и согласовать участников.',
    });
    await call(`${focus}/notes/${pinned.id}`, 'PATCH', { pinned: true });
    await call(`${focus}/communications`, 'POST', {
      kind: 'call',
      direction: 'outgoing',
      body: 'Демо-звонок: обсудили задачу и договорились о следующем шаге.',
    });
    await call(`${focus}/communications`, 'POST', {
      kind: 'email',
      direction: 'incoming',
      subject: 'Материалы для встречи',
      body: 'Демо-письмо: клиент прислал вопросы перед встречей.',
    });
    await call(`/entity-notes/company/${companies[1].id}`, 'POST', {
      body: 'Демо-заметка: компания заинтересована в пилоте.',
    });
    await call('/inbox', 'POST', {
      pipeline_id: pipeline.id,
      title: 'Новый запрос на консультацию',
      contact_name: 'Тестовый лид',
      company_name: 'Демо компания',
      email: 'lead@demo.example',
      source: 'Форма сайта',
      message: 'Хотим обсудить пилот.',
    });
    const upload = await fetch(`${innerUrl}/api/attachments/deal/${deals[0].id}`, {
      method: 'POST',
      headers: {
        Cookie: session,
        'Content-Type': 'application/octet-stream',
        'x-file-name': encodeURIComponent('demo-brief.txt'),
        'x-file-type': 'text/plain',
      },
      body: Buffer.from('today CRM demo file. No real customer data.\n'),
    });
    if (!upload.ok) throw new Error(`Демо-файл: ${upload.status}`);
  }

  // наполнение по порядку: команда, вторая воронка, справочник, сделки, задачи, история
  async function seed() {
    const { team } = await createTeam();
    const pipeline = (await call('/pipelines'))[0];
    const stages = await call(`/stages?pipeline_id=${pipeline.id}`);
    await call('/pipelines', 'POST', { name: 'Повторные продажи' });
    const { companies, contacts } = await createDirectory(team);
    const deals = await createDeals({ team, companies, contacts, stages });
    await createTasks({ team, deals });
    await createHistory({ deals, companies, pipeline });
  }

  try {
    execFileSync('initdb', ['-U', 'crm67_demo', '-A', 'trust', '--no-locale', '-E', 'UTF8', '-D', db], { env });
    ctl('-o', "-h '' -k " + work, '-l', work + '/postgres.log', 'start');
    started = true;
    child = spawn(binary, [], {
      stdio: 'inherit',
      env: {
        ...env,
        HOST: '127.0.0.1',
        PORT: String(port),
        UPLOAD_DIR: work + '/uploads',
        COOKIE_SECURE: '0',
        CRM67_DATABASE_URL: 'postgres://crm67_demo@localhost/postgres?host=' + work,
      },
    });
    child.once('exit', () => {
      if (!stopping) process.exit(1);
    });
    for (let i = 0; i < 200; i++) {
      const status = await fetch(innerUrl + '/api/status', { signal: AbortSignal.timeout(1000) }).catch(() => null);
      if (status) {
        const info = await status.json();
        if (!info.setup || info.database !== 'postgresql') throw new Error('Ожидалась пустая база PostgreSQL');
        await seed();
        for (const signal of signals) process.off(signal, abortStartup);
        return { base: innerUrl, cookie: session, stop };
      }
      await delay(50);
    }
    throw new Error('Демо CRM не запустилось');
  } catch (error) {
    await stop();
    throw error;
  }
}

export { demo };
