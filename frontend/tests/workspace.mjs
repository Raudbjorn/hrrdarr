export function workspaceLink(page, name) {
  return page.getByRole('navigation', { name: 'Workspace', exact: true })
    .getByRole('link', { name, exact: true });
}

export async function navigate(page, name) {
  const link = workspaceLink(page, name);
  const collapsed = page.locator('details:not([open]) > summary').filter({ hasText: /^\s*Workspace\s*$/ });
  // setViewportSize resolves before matchMedia delivers its change. Let the
  // responsive nav settle before deciding whether its disclosure needs opening.
  await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => resolve())));
  await link.or(collapsed).filter({ visible: true }).waitFor();
  if (await collapsed.isVisible()) await collapsed.click();
  await link.click();
}
