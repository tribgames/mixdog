import { useEffect, useId, useState, useSyncExternalStore } from 'react';
import { cancelConnectorLogin, completeConnectorLogin, useConnectorLogins } from './connector-connect';
import { caughtNotice, type ScreenNotice } from './ErrorNotice';
import { t } from './i18n';
import { OAuthLoginDialog, pasteErrorNotice } from './settings/oauth-login-flow';

const hosts: string[] = [];
const hostListeners = new Set<() => void>();
const firstHost = () => hosts[0] ?? '';
const subscribeHosts = (listener: () => void) => {
  hostListeners.add(listener);
  return () => hostListeners.delete(listener);
};
const notifyHosts = () => {
  for (const listener of hostListeners) listener();
};

export function ConnectorLoginDialogs() {
  const id = useId();
  useEffect(() => {
    hosts.push(id);
    notifyHosts();
    return () => {
      hosts.splice(hosts.indexOf(id), 1);
      notifyHosts();
    };
  }, [id]);
  const owner = useSyncExternalStore(subscribeHosts, firstHost, firstHost) === id;
  const logins = useConnectorLogins();
  const [errors, setErrors] = useState<Record<string, ScreenNotice>>({});
  if (!owner) return null;
  return (
    <>
      {logins
        .filter((login) => login.remote && login.flow && login.phase === 'browser')
        .map((login) => (
          <OAuthLoginDialog
            key={login.name}
            portal
            id={`connector-${login.name}`}
            closeLabel={t('Close OAuth login')}
            flow={login.flow ?? {}}
            error={caughtNotice(login.error)}
            disabled={false}
            paste={{
              title: t('Sign-in redirect URL or code'),
              placeholder: t('Paste the final redirect URL or code'),
              ariaLabel: t('Sign-in redirect URL or code'),
              error: errors[login.name] || '',
              onSubmit: (callbackUrl, form) => {
                setErrors((current) => ({ ...current, [login.name]: '' }));
                completeConnectorLogin(login.name, callbackUrl)
                  .then(() => form.reset())
                  .catch((reason) => setErrors((current) => ({ ...current, [login.name]: pasteErrorNotice(reason) })));
              },
            }}
            onClose={() => cancelConnectorLogin(login.name)}
          />
        ))}
    </>
  );
}
