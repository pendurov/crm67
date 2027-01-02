// CRM 67 — изменённая версия today CRM, 2027-01-02.
import { useEffect, useEffectEvent, useState } from 'react';
import type { Api } from './api.ts';
import { t } from './i18n.ts';

const names = {
  website: t('Сайт'),
  telegram: 'Telegram',
  wwchat: 'WWChat',
  max: 'MAX',
  avito: 'Avito',
  instagram: 'Instagram',
  facebook: 'Facebook',
  whatsapp: 'WhatsApp',
};
const labels = {
  name: t('Название'),
  url: t('Адрес сайта'),
  token: t('Токен бота'),
  replace_webhook: t('Разрешаю заменить текущее подключение бота. Сообщения перестанут поступать в прежнюю систему.'),
  asset_id: t('ID аккаунта'),
  page_id: t('ID страницы Facebook'),
  access_token: t('Токен доступа'),
};
type Schema = {
  channel: keyof typeof names;
  available: boolean;
  fields: { key: keyof typeof labels; type: string; secret: boolean; required: boolean }[];
};
type Channel = {
  id: string;
  channel: Schema['channel'];
  name: string;
  enabled: boolean;
  status: string;
  snippet?: string;
  url?: string;
};
type Snapshot = { schemas: Schema[]; channels: Channel[]; authorization_url?: string };
type Editor = { schema: Schema; item?: Channel };
type Command = {
  action: 'list' | 'connect' | 'disconnect' | 'update';
  channel?: string;
  id?: string;
  fields?: Record<string, string | boolean>;
};

function Widget({ snippet }: { snippet: string }) {
  const [message, setMessage] = useState('');
  return (
    <details className="integration-options">
      <summary>{t('Код виджета')}</summary>
      <p>{t('Вставьте код перед закрывающим тегом </body> на страницах сайта.')}</p>
      <textarea
        className="field"
        aria-label={t('Код виджета')}
        readOnly
        rows={4}
        value={snippet}
        onFocus={e => e.target.select()}
      />
      <button
        type="button"
        className="btn"
        onClick={async () => {
          try {
            await navigator.clipboard.writeText(snippet);
            setMessage(t('Скопировано'));
          } catch {
            setMessage(t('Выделите и скопируйте код вручную.'));
          }
        }}
      >
        {t('Скопировать код')}
      </button>
      <span role="status">{message}</span>
    </details>
  );
}

function ChannelForm({
  editor,
  busy,
  submit,
  cancel,
}: {
  editor: Editor;
  busy: boolean;
  submit: (cmd: Command) => void;
  cancel: () => void;
}) {
  const { schema, item } = editor;
  const channel = schema.channel;
  const meta = ['instagram', 'facebook', 'whatsapp'].includes(channel);
  const fields = schema.fields.filter(f => !item || !meta || f.key === 'access_token');
  return (
    <form
      className="integrations-form helpteo-editor"
      autoComplete="off"
      onSubmit={e => {
        e.preventDefault();
        const data = new FormData(e.currentTarget);
        const values: Record<string, string | boolean> = {};
        for (const f of fields) {
          if (f.type === 'boolean') {
            if (data.has(f.key)) values[f.key] = true;
            continue;
          }
          const value = String(data.get(f.key) ?? '').trim();
          if (value) values[f.key] = value;
        }
        submit({ action: item ? 'update' : 'connect', channel, id: item?.id, fields: values });
      }}
    >
      <strong>
        {names[channel]}
        {item ? ' · ' + item.name : ''}
      </strong>
      {fields.map(f =>
        f.type === 'boolean' ? (
          <fieldset key={f.key}>
            <label>
              <input className="check" type="checkbox" name={f.key} />
              {labels[f.key]}
            </label>
          </fieldset>
        ) : (
          <label key={f.key}>
            {f.key === 'asset_id' && channel === 'whatsapp'
              ? t('ID номера телефона')
              : f.key === 'asset_id' && channel === 'facebook'
                ? labels.page_id
                : labels[f.key]}
            <input
              className="field"
              name={f.key}
              type={f.secret ? 'password' : f.type === 'url' ? 'url' : 'text'}
              autoComplete={f.secret ? 'new-password' : 'off'}
              defaultValue={f.key === 'name' ? item?.name : f.key === 'url' ? item?.url : undefined}
              required={f.required && !(item && f.key === 'token')}
              placeholder={
                item && f.key === 'token'
                  ? t('Оставьте пустым, чтобы сохранить токен')
                  : f.key === 'url'
                    ? 'https://example.com'
                    : ''
              }
            />
          </label>
        ),
      )}
      <button className="btn btn-primary" disabled={busy}>
        {item ? t('Сохранить') : t('Подключить')}
      </button>
      <button type="button" className="btn btn-ghost" disabled={busy} onClick={cancel}>
        {t('Отмена')}
      </button>
    </form>
  );
}

export default function HelpteoChannels({ id, api, refresh }: { id: string; api: Api; refresh: () => Promise<void> }) {
  const [snapshot, setSnapshot] = useState<Snapshot>();
  const [editor, setEditor] = useState<Editor>();
  const [confirm, setConfirm] = useState('');
  const [busy, setBusy] = useState(false);
  const [failure, setFailure] = useState('');
  async function run(command: Command) {
    setBusy(true);
    setFailure('');
    try {
      const result = await api<Snapshot>('/integrations/hosted/' + id + '/channels', { method: 'POST', body: command });
      setSnapshot(result);
      setConfirm('');
      setEditor(undefined);
      await refresh();
    } catch (error) {
      setFailure(
        (error as { status?: number }).status === 400
          ? t('Helpteo не принял настройки канала')
          : t('Не удалось получить данные Helpteo. Обновите список каналов.'),
      );
    } finally {
      setBusy(false);
    }
  }
  const initial = useEffectEvent(() => run({ action: 'list' }));
  useEffect(() => {
    void initial();
  }, []);
  return (
    <section className="settings-card integrations-card">
      <div className="settings-card-title">
        <h2>{t('Управление каналами')}</h2>
        <button className="btn" disabled={busy} onClick={() => run({ action: 'list' })}>
          {t('Обновить')}
        </button>
      </div>
      {busy && <p role="status">{t('Загрузка…')}</p>}
      {snapshot?.authorization_url && (
        <div className="integrations-note">
          <a className="btn" href={snapshot.authorization_url} target="_blank" rel="noopener noreferrer">
            {t('Разрешить доступ в Avito')}
          </a>
          <p>{t('После подтверждения вернитесь сюда и обновите список каналов.')}</p>
        </div>
      )}
      {snapshot?.channels.map(item => {
        const schema = snapshot.schemas.find(s => s.channel === item.channel);
        const status = !item.enabled
          ? t('Отключено')
          : ['active', 'connected', 'online'].includes(item.status)
            ? t('Подключено')
            : item.status === 'pending'
              ? t('Ожидает подтверждения')
              : t('Проверьте подключение');
        return (
          <div className="helpteo-channel" key={item.id}>
            <div className="helpteo-row">
              <div>
                <strong>{item.name}</strong>
                <p>
                  {names[item.channel]} · {status}
                </p>
                {item.url && <p>{item.url}</p>}
              </div>
              {confirm === item.id ? (
                <>
                  <span>{t('Отключить канал? История переписки сохранится.')}</span>
                  <button
                    className="btn"
                    disabled={busy}
                    onClick={() => run({ action: 'disconnect', channel: item.channel, id: item.id })}
                  >
                    {t('Да, отключить')}
                  </button>
                  <button className="btn btn-ghost" disabled={busy} onClick={() => setConfirm('')}>
                    {t('Отмена')}
                  </button>
                </>
              ) : (
                <>
                  {schema?.available && item.channel !== 'avito' && (
                    <button
                      className="btn"
                      disabled={busy}
                      onClick={() => {
                        setConfirm('');
                        setEditor({ schema, item });
                      }}
                    >
                      {t('Изменить')}
                    </button>
                  )}
                  <button
                    className="btn btn-ghost"
                    disabled={busy || (!item.enabled && !schema?.available)}
                    onClick={() => {
                      setEditor(undefined);
                      if (item.enabled) setConfirm(item.id);
                      else
                        void run({ action: 'update', channel: item.channel, id: item.id, fields: { enabled: true } });
                    }}
                  >
                    {item.enabled ? t('Отключить') : t('Включить')}
                  </button>
                </>
              )}
            </div>
            {item.snippet && <Widget snippet={item.snippet} />}
            {editor?.item?.id === item.id && (
              <ChannelForm editor={editor} busy={busy} submit={run} cancel={() => setEditor(undefined)} />
            )}
          </div>
        );
      })}
      {snapshot && (
        <div className="integrations-form">
          <strong>{t('Добавить канал')}</strong>
          {snapshot.schemas.map(schema => (
            <button
              className={'btn ' + (editor?.schema === schema && !editor.item ? 'btn-primary' : '')}
              disabled={busy || !schema.available}
              key={schema.channel}
              onClick={() => {
                setConfirm('');
                setEditor({ schema });
              }}
            >
              {names[schema.channel]}
              {!schema.available ? ' · ' + t('Недоступно') : ''}
            </button>
          ))}
        </div>
      )}
      {editor && !editor.item && (
        <ChannelForm
          key={editor.schema.channel}
          editor={editor}
          busy={busy}
          submit={run}
          cancel={() => setEditor(undefined)}
        />
      )}
      {failure && (
        <p className="integrations-note" role="alert">
          {failure}
        </p>
      )}
    </section>
  );
}
