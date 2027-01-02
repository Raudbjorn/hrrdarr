export function workspaceLink(page, name) {
  return page.getByRole('navigation', { name: 'Workspace', exact: true })
    .getByRole('link', { name, exact: true });
}

export async function navigate(page, name) {
  if (name === 'Providers') {
    // Reasoning (#908): Workspace navigation now splits Indexers (#/settings/indexers) and
    // Download clients (#/settings/downloadclients), while #/settings/providers stays active
    // as a compatibility alias for unified provider workflows and existing browser journeys.
    await page.evaluate(() => { location.hash = '#/settings/providers'; });
    return;
  }
  const link = workspaceLink(page, name);
  const collapsed = page.locator('details:not([open]) > summary').filter({ hasText: /^\s*Workspace\s*$/ });
  // setViewportSize resolves before matchMedia delivers its change. Let the
  // responsive nav settle before deciding whether its disclosure needs opening.
  await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => resolve())));
  await link.or(collapsed).filter({ visible: true }).waitFor();
  if (await collapsed.isVisible()) await collapsed.click();
  await link.click();
}

/** Adds a title by its own path, without a library root, and returns the path field. */
export async function catalogDirectory(page) {
  await page.getByRole('combobox', { name: 'Library root', exact: true }).selectOption('catalog');
  return page.getByLabel('Existing library directory', { exact: true });
}

/** The TV season picker uses the same metadata capacity as the final lookup.
 * Wait for it before submitting so the add never races that initial read. */
export async function addFromCatalogue(page) {
  await page.getByText('Loading seasons…', { exact: true }).waitFor({state: 'hidden'});
  await page.getByRole('button', { name: 'Add to library', exact: true }).click();
}

/** Changing media while a schedule draft is open requires explicit discard. */
export function allowScheduleDiscard(page, errors) {
  page.on('dialog', async dialog => {
    if (dialog.message() === 'Discard unsaved completed-download and schedule changes for this selection?') {
      await dialog.accept();
    } else {
      errors.push('Unexpected dialog: ' + dialog.message());
      await dialog.dismiss();
    }
  });
}
