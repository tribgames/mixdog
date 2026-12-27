import './words';

import { renderToStaticMarkup } from 'react-dom/server.edge';

import { MENU } from '../stats-menu';

/** The menu's entries as the web page has them in its own HTML: it stands there before anything of the statistics is
 *  loaded. The page's title and what it means go with each. */
export const menuHtml = (): string =>
  renderToStaticMarkup(
    MENU.map(({ label, pages }) => (
      <section key={label}>
        {label && <h2>{label}</h2>}
        {pages.map(({ id, label: name, title, hint, icon: Icon }) => (
          <a key={id} href={`#${id}`} data-title={title} data-hint={hint}>
            <Icon size={16} strokeWidth={1.5} aria-hidden="true" />
            {name}
          </a>
        ))}
      </section>
    ))
  );
