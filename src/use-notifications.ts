// CRM 67 — изменённая версия today CRM, 2027-01-01.
import type { CurrentUser, Notification } from './types/api.ts';
import { useCallback, useEffect, useState } from 'react';
import { api } from './api.ts';
import { quiet } from './quiet.ts';
import { can, isGuestAuth } from './access.ts';

type Reminder = { due: boolean };
type DonateReminder = { due: false } | { due: true; months: number; team: number };

export function useNotifications(auth: CurrentUser | null, view: string) {
  const [notifications, setNotifications] = useState<Notification[]>([]),
    [donate, setDonate] = useState<DonateReminder | null>(null),
    [share, setShare] = useState<Reminder | null>(null);
  const userId = auth?.id,
    maintains = can(auth, 'settings.maintenance'),
    guest = isGuestAuth(auth);
  const loadNotifications = useCallback(() => {
    if (!userId || guest) return;
    api<Reminder>('/me/share-reminder').then(setShare).catch(quiet('напоминание рассказать о CRM'));
    if (!maintains) return;
    api<Notification[]>('/notifications').then(setNotifications).catch(quiet('уведомления'));
    api<DonateReminder>('/me/donate-reminder').then(setDonate).catch(quiet('напоминание о поддержке'));
  }, [userId, maintains, guest]);
  useEffect(() => {
    loadNotifications();
    const timer = setInterval(loadNotifications, 300000);
    return () => clearInterval(timer);
  }, [loadNotifications]);
  useEffect(() => {
    if (view === 'settings') loadNotifications();
  }, [view, loadNotifications]);
  return {
    notifications,
    loadNotifications,
    donateDue: !!donate?.due || !!share?.due,
    donate,
  };
}
