const bytes = (text: string) => new TextEncoder().encode(text).length;

export type AccountDraft = { username: string; name: string; current: string; next: string; repeated: string };

/** What to correct before the change is sent, or an empty string. The server checks the same limits. */
export function accountProblem({ username, name, current, next, repeated }: AccountDraft): string {
  if (!name || bytes(name) > 64 || /\p{Cc}/u.test(name)) return 'Use a username of 1 to 64 bytes without control characters.';
  if (!current) return 'Enter your current password.';
  if (next !== repeated) return 'The new passwords do not match.';
  if (next && (bytes(next) < 12 || bytes(next) > 256)) return 'Use a new password of 12 to 256 bytes.';
  if (!next && name === username) return 'Enter a new username or a new password.';
  return '';
}

/** The request for a valid draft. An unedited name is left out, so a tab with an old name can't restore it. */
export function accountChange({ username, name, current, next }: AccountDraft) {
  return { current_password: current, ...(name === username ? {} : { username: name }), ...(next ? { new_password: next } : {}) };
}

export function accountRefusal(status: number | undefined, message: string, code?: string): string {
  if (code === 'account_busy') return 'Nothing was changed, because another operation such as a restore is running. Try again when it ends.';
  if (status === 403) return 'The current password is not correct. Nothing was changed.';
  if (status === 429) return 'Too many attempts. Wait a minute before trying again.';
  if (status === 400 || status === 401) return message;
  return 'The change could not be confirmed. Sign in again in a private window to see which password works.';
}
