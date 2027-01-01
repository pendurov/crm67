// CRM 67 — изменённая версия today CRM, 2027-01-01.
import type { ExpiringItem, Notification } from './types/api.ts';
import type { Api } from './api.ts';
type SettingsProps = { api: Api; onError: (error: unknown) => void };
import { t, intlLocale } from './i18n.ts';
import { useCallback, useEffect, useState } from 'react';

import { Undo, Delete } from './icons.tsx';
import './settings-notifications.css';

const RESTORE = { deal: '/deals/', task: '/tasks/', contact: '/contacts/', company: '/companies/' };
// время из базы: «ГГГГ-ММ-ДД ЧЧ:ММ:СС» по UTC или ISO
const toDate = (s: string) => new Date(String(s).includes('T') ? s : String(s).replace(' ', 'T') + 'Z');
const day = (s: string) => toDate(s).toLocaleDateString(intlLocale(), { day: 'numeric', month: 'long' });

export function NotificationsSettings({ api, onError, onChanged }: SettingsProps & { onChanged?: () => void }) {
  const [notices, setNotices] = useState<Notification[] | null>(null),
    [items, setItems] = useState<ExpiringItem[]>([]),
    [busy, setBusy] = useState(false),
    [confirm, setConfirm] = useState<string | null>(null);
  const load = useCallback(async () => {
    try {
      const [list, expiring] = await Promise.all([
        api<Notification[]>('/notifications'),
        api<ExpiringItem[]>('/trash/expiring'),
      ]);
      setNotices(list);
      setItems(expiring);
    } catch (error) {
      onError(error);
    }
  }, [api, onError]);
  useEffect(() => {
    load();
  }, [load]);
  const act = async (work: () => Promise<unknown>) => {
    setBusy(true);
    try {
      await work();
      setConfirm(null);
      await load();
      onChanged?.();
    } catch (error) {
      onError(error);
    } finally {
      setBusy(false);
    }
  };
  const restore = (item: ExpiringItem) => act(() => api(`${RESTORE[item.kind]}${item.id}/restore`, { method: 'POST' }));
  const purge = (list: ExpiringItem[]) =>
    act(() =>
      api('/trash/purge', {
        method: 'POST',
        body: { confirm: true, items: list.map(({ kind, id }) => ({ kind, id })) },
      }),
    );
  if (!notices) return <div className="settings-body">{t('Загружаем…')}</div>;
  return (
    <div className="settings-body">
      {notices.length === 0 && (
        <section className="settings-card notices-empty">
          <p>{t('Уведомлений нет.')}</p>
        </section>
      )}
      {notices.map(notice => (
        <section className="settings-card notice-card" key={notice.id}>
          <div className="settings-card-title">
            <div>
              <h2>{notice.title}</h2>
              <p>{notice.text}</p>
            </div>
          </div>
          {notice.id === 'trash' && (
            <>
              <table className="notice-table">
                <thead>
                  <tr>
                    <th>{t('Запись')}</th>
                    <th>{t('В корзине с')}</th>
                    {!notice.review_only && <th>{t('Удалится')}</th>}
                    <th aria-label={t('Действия')} />
                  </tr>
                </thead>
                <tbody>
                  {items.map(item => {
                    const key = `${item.kind}:${item.id}`;
                    return (
                      <tr key={key}>
                        <td>
                          <small>{item.kind_label}</small> {item.name}
                        </td>
                        <td>{day(item.deleted_at)}</td>
                        {!notice.review_only && (
                          <td>
                            {item.days_left > 0
                              ? t('{0}, через {1} дн.', { 0: day(item.purge_at), 1: item.days_left })
                              : t('этой ночью')}
                          </td>
                        )}
                        <td>
                          <div className="notice-actions">
                            <button className="btn btn-sm" disabled={busy} onClick={() => restore(item)}>
                              <Undo size="sm" /> {t('Восстановить')}
                            </button>
                            {!notice.review_only &&
                              (confirm === key ? (
                                <>
                                  <button
                                    className="btn btn-sm btn-danger"
                                    disabled={busy}
                                    onClick={() => purge([item])}
                                  >
                                    {t('Удалить навсегда')}
                                  </button>
                                  <button className="btn btn-sm btn-ghost" onClick={() => setConfirm(null)}>
                                    {t('Отмена')}
                                  </button>
                                </>
                              ) : (
                                <button
                                  className="btn btn-sm btn-ghost"
                                  disabled={busy}
                                  onClick={() => setConfirm(key)}
                                >
                                  <Delete size="sm" /> {t('Удалить сейчас')}
                                </button>
                              ))}
                          </div>
                        </td>
                      </tr>
                    );
                  })}
                </tbody>
              </table>
              {!notice.review_only && items.length > 1 && (
                <div className="notice-footer">
                  {confirm === 'all' ? (
                    <>
                      <span>
                        {t('Удалить навсегда все')} {items.length}
                        {t('? Вернуть их будет нельзя.')}
                      </span>
                      <button className="btn btn-danger" disabled={busy} onClick={() => purge(items)}>
                        {t('Да, удалить навсегда')}
                      </button>
                      <button className="btn btn-ghost" onClick={() => setConfirm(null)}>
                        {t('Отмена')}
                      </button>
                    </>
                  ) : (
                    <button className="btn" disabled={busy} onClick={() => setConfirm('all')}>
                      <Delete size="sm" /> {t('Удалить все сейчас')}
                    </button>
                  )}
                </div>
              )}
            </>
          )}
        </section>
      ))}
    </div>
  );
}
