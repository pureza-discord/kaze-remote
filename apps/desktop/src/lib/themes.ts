export interface ThemePalette {
  bg: string;
  bg2: string;
  bg3: string;
  line: string;
  text: string;
  text2: string;
  text3: string;
  accent: string;
  gold: string;
  danger: string;
  ok: string;
  scheme: 'dark' | 'light';
}

export interface ThemeDef {
  id: string;
  name: string;
  kanji: string;
  palette: ThemePalette;
}

export const BUILTIN_THEMES: ThemeDef[] = [
  {
    id: 'yasuo',
    name: 'Yasuo',
    kanji: '風',
    palette: {
      bg: '#080B10',
      bg2: '#0D121B',
      bg3: '#141C29',
      line: '#222D3F',
      text: '#F2EFE9',
      text2: '#A6B4C8',
      text3: '#76869E',
      accent: '#5BC8E8',
      gold: '#D9AE55',
      danger: '#F27478',
      ok: '#3DD68C',
      scheme: 'dark',
    },
  },
  {
    id: 'jett',
    name: 'Jett',
    kanji: '刃',
    palette: {
      bg: '#080D16',
      bg2: '#0E1724',
      bg3: '#162336',
      line: '#263650',
      text: '#EFF5FC',
      text2: '#A8B8CE',
      text3: '#7C8FA9',
      accent: '#7DD3FC',
      gold: '#A5B4FC',
      danger: '#FB7185',
      ok: '#34D399',
      scheme: 'dark',
    },
  },
  {
    id: 'sakura',
    name: 'Sakura',
    kanji: '桜',
    palette: {
      bg: '#120A11',
      bg2: '#1B101A',
      bg3: '#271725',
      line: '#3D2539',
      text: '#F5ECF1',
      text2: '#C3AAB9',
      text3: '#957C8C',
      accent: '#F472B6',
      gold: '#FBBF24',
      danger: '#FB7185',
      ok: '#4ADE80',
      scheme: 'dark',
    },
  },
  {
    id: 'sumi',
    name: 'Sumi',
    kanji: '墨',
    palette: {
      bg: '#07080A',
      bg2: '#0E1015',
      bg3: '#171B22',
      line: '#252A35',
      text: '#EFECE4',
      text2: '#AAB1BC',
      text3: '#7F8794',
      accent: '#CBD5E1',
      gold: '#D4AF37',
      danger: '#F06A6E',
      ok: '#4ADE80',
      scheme: 'dark',
    },
  },
  {
    id: 'torii',
    name: 'Torii',
    kanji: '鳥',
    palette: {
      bg: '#120A0A',
      bg2: '#1C1111',
      bg3: '#281818',
      line: '#402626',
      text: '#F5ECE7',
      text2: '#C2A8A3',
      text3: '#947874',
      accent: '#F05A5A',
      gold: '#EAB308',
      danger: '#F87171',
      ok: '#4ADE80',
      scheme: 'dark',
    },
  },
  {
    id: 'light',
    name: 'Claro',
    kanji: '紙',
    palette: {
      bg: '#F4F1EA',
      bg2: '#FCFBF8',
      bg3: '#EAE4D8',
      line: '#CFC7B6',
      text: '#171C24',
      text2: '#424E5E',
      text3: '#5E6B7D',
      accent: '#0284C7',
      gold: '#B45309',
      danger: '#DC2626',
      ok: '#15803D',
      scheme: 'light',
    },
  },
];

export function applyTheme(themeId: string, density = 'compact', reduceMotion = false): void {
  const p = BUILTIN_THEMES.find((t) => t.id === themeId)?.palette ?? BUILTIN_THEMES[0]!.palette;
  const root = document.documentElement;
  const s = root.style;
  s.setProperty('--bg', p.bg);
  s.setProperty('--bg-2', p.bg2);
  s.setProperty('--bg-3', p.bg3);
  s.setProperty('--line', p.line);
  s.setProperty('--text', p.text);
  s.setProperty('--text-2', p.text2);
  s.setProperty('--text-3', p.text3);
  s.setProperty('--accent', p.accent);
  s.setProperty('--gold', p.gold);
  s.setProperty('--danger', p.danger);
  s.setProperty('--ok', p.ok);
  s.setProperty('color-scheme', p.scheme);
  root.dataset.density = density;
  root.dataset.reduceMotion = reduceMotion ? '1' : '0';
}
