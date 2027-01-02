// CRM 67 — изменённая версия today CRM, 2027-01-02.
import { useEffect, useEffectEvent, useState } from 'react';
import type { Pipeline, StaffMember, Channel } from './types/api.ts';
import type { Api } from './api.ts';
import { assignable } from './access.ts';
import { t } from './i18n.ts';
import HelpteoChannels from './HelpteoChannels.tsx';
import Select from './Select.tsx';
import './integrations.css';

export default function HostedSettings({
  provider,
  api,
  users,
  pipelines,
  onRefresh,
  onError,
}: {
  provider: Hosted['provider'];
  api: Api;
  users: StaffMember[];
  pipelines: Pipeline[];
  onRefresh: () => void | Promise<void>;
  onError: (error: unknown) => void;
}) {
  const mail = provider === 'mail67';
  const [services, setServices] = useState<Hosted[] | null>(null);
  const [selected, setSelected] = useState('');
  const [busy, setBusy] = useState(false);
  const [failed, setFailed] = useState(false);
  const [saved, setSaved] = useState(false);
  const load = async () => {
    const all = await api<Hosted[]>('/integrations/hosted');
    setServices(all.filter(item => item.provider === provider));
  };
  async function update(service?: Hosted, body?: Record<string, unknown>) {
    setBusy(true);
    setSaved(false);
    setFailed(false);
    try {
      if (service) await api('/integrations/hosted/' + service.id, { method: 'POST', body });
      await load();
      if (service) {
        setSaved(true);
        await onRefresh();
      }
    } catch (error) {
      setFailed(true);
      onError(error);
    } finally {
      setBusy(false);
    }
  }
  const initial = useEffectEvent(() => update());
  useEffect(() => {
    void initial();
  }, []);
  const box = services?.find(s => s.id === selected) ?? services?.[0];
  const available = mail ? (box ? [box] : []) : (services ?? []);
  const active = pipelines.filter(p => !p.archived_at);
  return (
    <div className="settings-body integrations-page">
      <section className="settings-card integrations-card">
        <div className="settings-card-title">
          <div>
            <h2>{mail ? t('Почта 67') : 'Helpteo'}</h2>
            <p>
              {mail
                ? t('Ведите переписку в сделках. Письма новых клиентов могут создавать заявки во «Входящих».')
                : t('Принимайте сообщения с сайта, из мессенджеров и социальных сетей в разделе «Обращения».')}
            </p>
          </div>
        </div>
        {failed ? (
          <p role="alert">{t('Не удалось обновить подключение.')}</p>
        ) : !services ? (
          <p role="status">{t('Загрузка…')}</p>
        ) : !services.length ? (
          <p role="status">
            {mail
              ? t('В 67hosting выберите ящик и разрешите передачу писем в эту CRM.')
              : t('Helpteo пока не привязан к этой CRM.')}
          </p>
        ) : null}
        {(mail || !services?.length) && (
          <div className="integrations-form">
            {mail && (
              <a
                className="btn btn-ghost"
                href="https://app.67hosting.ru/app/mail"
                target="_blank"
                rel="noopener noreferrer"
              >
                {t('Управление ящиками')}
              </a>
            )}
            <button type="button" className="btn" disabled={busy} onClick={() => update()}>
              {t('Обновить')}
            </button>
          </div>
        )}
        {saved && <p role="status">{t('Настройки сохранены')}</p>}
      </section>
      {mail && services && services.length > 1 && (
        <label>
          {t('Почта 67 · выберите ящик')}
          <Select
            className="field"
            value={box?.id ?? ''}
            onChange={e => {
              setSaved(false);
              setSelected(e.target.value);
            }}
          >
            {services.map(b => (
              <option key={b.id} value={b.id}>
                {b.name}
                {b.state?.active ? ' · ' + t('Подключено') : ''}
              </option>
            ))}
          </Select>
        </label>
      )}
      {!mail &&
        available.map(service => (
          <HelpteoChannels
            key={service.id}
            id={service.id}
            api={api}
            refresh={async () => {
              await load();
              await onRefresh();
            }}
          />
        ))}
      {available
        .filter(s => mail || s.channels.length > 0)
        .map(service => (
          <HostedForm
            key={service.id + JSON.stringify(service.state)}
            service={service}
            users={assignable(users)}
            pipelines={active}
            busy={busy}
            save={body => update(service, body)}
          />
        ))}
    </div>
  );
}
type Hosted = {
  id: string;
  provider: 'mail67' | 'helpteo';
  name: string;
  channels: Channel[];
  owners?: { id: number; name: string; pipeline_ids: number[] | null }[];
  state: null | {
    active: boolean;
    pipeline_id: number;
    personal: boolean;
    owner_id: number | null;
    inbox_unknown: boolean;
  };
};
function HostedForm({
  service,
  users,
  pipelines,
  busy,
  save,
}: {
  service: Hosted;
  users: StaffMember[];
  pipelines: Pipeline[];
  busy: boolean;
  save: (body: Record<string, unknown>) => void;
}) {
  const { state, name, channels } = service;
  const mail = service.provider === 'mail67';
  const [pipeline, setPipeline] = useState(String(state?.pipeline_id ?? pipelines[0]?.id ?? ''));
  const [owner, setOwner] = useState(String(state?.owner_id ?? ''));
  const [inbox, setInbox] = useState(state?.inbox_unknown ?? true);
  return (
    <section className="settings-card integrations-card">
      <div className="settings-card-title">
        <div>
          <h2>{mail ? name : t('Новые обращения')}</h2>
          {!mail && <p>{channels.map(c => c.title).join(' · ')}</p>}
          <p>{state?.active ? t('Подключено') : t('Не подключено')}</p>
        </div>
      </div>
      {(mail || channels.length > 0) && (
        <form
          className="integrations-form"
          onSubmit={e => {
            e.preventDefault();
            save({
              active: true,
              pipeline_id: Number(pipeline),
              personal: mail && !!owner,
              owner_id: owner ? Number(owner) : null,
              inbox_unknown: inbox && !owner,
            });
          }}
        >
          <label>
            {t('Воронка для обращений')}
            <Select
              className="field"
              required
              value={pipeline}
              onChange={e => {
                setPipeline(e.target.value);
                if (!mail) setOwner('');
              }}
            >
              <option value="">{t('Выберите воронку')}</option>
              {pipelines.map(p => (
                <option key={p.id} value={String(p.id)}>
                  {p.name}
                </option>
              ))}
            </Select>
          </label>
          {!mail && (
            <label>
              {t('Ответственный')}
              <Select className="field" value={owner} onChange={e => setOwner(e.target.value)}>
                <option value="">{t('Без ответственного')}</option>
                {service.owners
                  ?.filter(u => u.pipeline_ids === null || u.pipeline_ids.includes(Number(pipeline)))
                  .map(u => (
                    <option key={u.id} value={String(u.id)}>
                      {u.name}
                    </option>
                  ))}
              </Select>
            </label>
          )}
          {mail && (
            <>
              <label>
                {t('Кто может отправлять письма')}
                <Select className="field" value={owner} onChange={e => setOwner(e.target.value)}>
                  <option value="">{t('Все, кто может писать клиентам')}</option>
                  {users.map(u => (
                    <option key={u.id} value={String(u.id)}>
                      {u.name}
                    </option>
                  ))}
                </Select>
              </label>
              {owner ? (
                <p>
                  {t('В CRM попадут только письма по сделкам. Их увидят сотрудники с доступом к переписке сделки.')}
                </p>
              ) : (
                <fieldset>
                  <label>
                    <input
                      className="check"
                      type="checkbox"
                      checked={inbox}
                      onChange={e => setInbox(e.target.checked)}
                    />
                    {t('Создавать заявки из писем новых клиентов')}
                  </label>
                </fieldset>
              )}
            </>
          )}
          <div>
            <button className="btn btn-primary" type="submit" disabled={busy || (!mail && !channels.length)}>
              {state?.active ? t('Сохранить') : t('Подключить')}
            </button>
            {state?.active && (
              <button className="btn btn-ghost" type="button" disabled={busy} onClick={() => save({ active: false })}>
                {mail ? t('Отключить') : t('Приостановить приём')}
              </button>
            )}
          </div>
        </form>
      )}
    </section>
  );
}
