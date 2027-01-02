import assert from 'node:assert/strict';
import test from 'node:test';
import { createServer } from 'vite';
import {
  CATALOGS,
  INTERFACE_LANGUAGES,
  INTERFACE_LANGUAGE_CODES,
  detectInterfaceLanguage,
  isInterfaceLanguage,
  languageKey,
  translate,
} from '../src/lib/i18n.ts';
import { defaultDisplay, validDisplay } from '../src/lib/display.ts';

test('every locale pack preserves interpolation slots and has non-empty translations', () => {
  const slots = text => (text.match(/\{\w+\}/g) ?? []).sort();
  assert.equal(INTERFACE_LANGUAGES.length, 16);
  assert.equal(Object.keys(CATALOGS).length, 15);
  for (const code of INTERFACE_LANGUAGE_CODES) {
    assert.equal(isInterfaceLanguage(code), true, code);
    if (code === 'en') continue;
    const pack = CATALOGS[code];
    assert.ok(pack && Object.keys(pack).length >= 280, `${code} pack should cover core chrome`);
    for (const [key, value] of Object.entries(pack)) {
      assert.equal(typeof value, 'string', `${code}:${key}`);
      assert.ok(value.trim().length > 0, `${code}:${key} must not be blank`);
      assert.deepEqual(slots(value), slots(key), `${code}:${key}`);
    }
    assert.notEqual(translate(code, 'Settings'), 'Settings', code);
    assert.notEqual(translate(code, 'Library'), 'Library', code);
    assert.notEqual(translate(code, 'Save'), 'Save', code);
    assert.equal(translate(code, 'An untranslated diagnostic note'), 'An untranslated diagnostic note', code);
    assert.equal(translate(code, 'toString'), 'toString', code);
    assert.equal(translate(code, 'constructor'), 'constructor', code);
  }
  assert.equal(translate('is', 'Sync now {0}', { 0: 'TV {0}' }), 'Samstilla TV {0} núna');
});

test('interface text falls back to English and inserts values only once across languages', () => {
  assert.equal(translate('is', 'Save'), 'Vista');
  assert.equal(translate('de', 'Save'), 'Speichern');
  assert.equal(translate('pt-br', 'Save'), 'Salvar');
  assert.equal(translate('ja', 'Save'), '保存');
  assert.equal(translate('ko', 'Save'), '저장');
  assert.equal(translate('zh-cn', 'Save'), '保存');
  assert.equal(translate('is', 'toString'), 'toString');
  assert.equal(translate('is', 'An unknown message'), 'An unknown message');
  for (const language of ['en', undefined, 'zz']) {
    assert.equal(translate(language, 'Remove filter {filter}', { filter: '$& {filter}' }), 'Remove filter $& {filter}');
  }
  assert.equal(translate('is', 'Remove filter {filter}', { filter: 'Save' }), 'Fjarlægja síuna Save');
  assert.equal(translate('de', 'Remove filter {filter}', { filter: '$& {filter}' }), 'Filter $& {filter} entfernen');
  assert.equal(translate('pt-br', '{count} of 32 saved filters', { count: 4 }), '4 de 32 filtros salvos');
});

test('detectInterfaceLanguage and validDisplay accept all 16 supported languages', () => {
  assert.equal(detectInterfaceLanguage(undefined), 'en');
  assert.equal(detectInterfaceLanguage('en-GB'), 'en');
  assert.equal(detectInterfaceLanguage('is-IS'), 'is');
  assert.equal(detectInterfaceLanguage('de-AT'), 'de');
  assert.equal(detectInterfaceLanguage('no-NO'), 'nb');
  assert.equal(detectInterfaceLanguage('nb-NO'), 'nb');
  assert.equal(detectInterfaceLanguage('pt-BR'), 'pt-br');
  assert.equal(detectInterfaceLanguage('pt-PT'), 'pt-br');
  assert.equal(detectInterfaceLanguage('zh-CN'), 'zh-cn');
  assert.equal(detectInterfaceLanguage('zh-Hans-SG'), 'zh-cn');
  assert.equal(detectInterfaceLanguage('ja-JP'), 'ja');
  assert.equal(detectInterfaceLanguage('ko-KR'), 'ko');
  assert.equal(detectInterfaceLanguage('xx-YY'), 'en');
  assert.equal(detectInterfaceLanguage(['ar-SA', 'de-DE', 'en-US']), 'de');
  assert.equal(detectInterfaceLanguage(['en-US', 'de-DE']), 'en');
  assert.equal(detectInterfaceLanguage(['xx-YY', 'pt-PT']), 'pt-br');
  assert.equal(detectInterfaceLanguage(['xx-YY', 'zz-ZZ']), 'en');

  for (const domain of ['tv', 'movies']) {
    for (const code of INTERFACE_LANGUAGE_CODES) {
      const display = { ...defaultDisplay(domain), language: code };
      assert.equal(validDisplay(display, domain), true, `${domain}:${code}`);
    }
    assert.equal(validDisplay({ ...defaultDisplay(domain), language: 'zz' }, domain), false);
  }
});

test('settings index and display controls render all 16 languages and localized labels', async t => {
  const server = await createServer({ server: { middlewareMode: true, hmr: false }, appType: 'custom' });
  t.after(() => server.close());
  const { render } = await server.ssrLoadModule('svelte/server');
  const { default: Settings } = await server.ssrLoadModule('/src/lib/SettingsIndex.svelte');
  const { default: DisplayControls } = await server.ssrLoadModule('/src/lib/DisplayControls.svelte');

  const cases = [
    ['is', 'Stillingaflokkar', 'Viðmótsstillingar', 'Safnsýn og vistaðar titilsíur'],
    ['de', 'Einstellungsbereiche', 'Oberflächeneinstellungen', 'Bibliotheksansichten und gespeicherte Titelfilter'],
    ['fr', 'Sections des paramètres', "Paramètres d'interface", 'Vues de la bibliothèque et filtres de titres enregistrés'],
    ['pt-br', 'Seções de configurações', 'Configurações de interface', 'Visualizações da biblioteca e filtros de títulos salvos'],
    ['ja', '設定セクション', 'UI設定', 'ライブラリ表示と保存済みタイトルフィルター'],
    ['ko', '설정 섹션', 'UI 설정', '라이브러리 보기 및 저장된 제목 필터'],
    ['zh-cn', '设置分类', '界面设置', '媒体库视图与已保存的标题筛选器'],
  ];
  for (const [lang, ariaLabel, uiHeading, description] of cases) {
    const { body } = render(Settings, { context: new Map([[languageKey, () => lang]]) });
    assert.ok(body.includes(`aria-label="${ariaLabel}"`), `${lang}: aria-label`);
    assert.ok(body.includes(uiHeading), `${lang}: ui heading`);
    assert.ok(body.includes(description), `${lang}: description`);
  }
  assert.match(render(Settings).body, /Library views and saved title filters/);

  const controls = render(DisplayControls, {
    props: { domain: 'tv', value: defaultDisplay('tv'), onchange: () => {} },
    context: new Map([[languageKey, () => 'de']]),
  }).body;
  assert.ok(controls.includes('Oberflächensprache'));
  for (const option of INTERFACE_LANGUAGES) {
    assert.ok(
      controls.includes(`value="${option.code}" lang="${option.code}"`),
      `DisplayControls missing option ${option.code}`,
    );
  }
});
