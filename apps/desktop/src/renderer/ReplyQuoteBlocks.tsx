// The composer's blocks for the passages its next message quotes.
import { X } from 'lucide-react';
import { t } from './i18n';
import { quoteCardText, removeReplyQuote, useReplyQuotes } from './reply-quotes';

export function ReplyQuoteBlocks({ sessionId, locked }: { sessionId?: string; locked: boolean }) {
  const quotes = useReplyQuotes(sessionId);
  if (!sessionId || !quotes.length) return null;
  return (
    <ul className="composer-quotes" aria-label={t('Quoted text')}>
      {quotes.map((quote, index) => (
        <li key={quote} className="composer-quote">
          <blockquote title={quoteCardText(quotes, quote)}>{quoteCardText(quotes, quote)}</blockquote>
          <button
            type="button"
            className="composer-quote-remove"
            aria-label={t('Remove quote')}
            data-tooltip={t('Remove quote')}
            disabled={locked}
            onClick={() => removeReplyQuote(sessionId, index)}
          >
            <X size={14} aria-hidden="true" />
          </button>
        </li>
      ))}
    </ul>
  );
}
