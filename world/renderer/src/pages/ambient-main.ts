/** ambient.html (WP-02 page contract): the fullscreen ambient view; any key, click or 8 px move exits. */
import { startPage } from './glue.ts';
import { mountNeedsYouCard } from './card.ts';

const { r, now } = startPage('ambient');
mountNeedsYouCard(r, now);

// The one intentional control inside the scene. Every other key, click or large movement still exits.
function mountPostcardButton(): void {
  const boot = (window as unknown as { __BUSYHOLM_BOOT__?: { os?: string } }).__BUSYHOLM_BOOT__;
  if (boot?.os !== 'macos' || !window.__TAURI__) return;
  const b = document.createElement('button');
  b.type = 'button';
  b.textContent = 'Press P for a postcard';
  b.setAttribute('aria-label', 'Save a postcard of this island. Press P.');
  Object.assign(b.style, {
    position: 'fixed', right: 'max(22px, env(safe-area-inset-right))', bottom: 'max(22px, env(safe-area-inset-bottom))',
    zIndex: '4', font: '600 15px -apple-system, BlinkMacSystemFont, system-ui, sans-serif',
    color: '#2B2A33', background: 'rgba(247,238,220,0.88)', border: '1px solid rgba(43,42,51,0.24)',
    borderRadius: '999px', padding: '10px 15px', boxShadow: '0 3px 14px rgba(20,20,30,0.24)', cursor: 'pointer',
  });
  b.addEventListener('mousedown', (e) => e.stopPropagation());
  b.addEventListener('keydown', (e) => {
    if (e.key === 'Enter' || e.key === ' ') e.stopPropagation();
  });
  b.addEventListener('click', (e) => {
    e.stopPropagation();
    openPostcard();
  });
  document.body.appendChild(b);
}
mountPostcardButton();
// WP-12's guard (contracts/CHANGES.md): input in the first 600 ms does not count (a cursor still
// travelling from the tray), and auto-repeat of the shortcut's held key does not count for 1.5 s.
const opened = performance.now();
const settled = () => performance.now() - opened >= 600;
let origin: [number, number] | null = null;
const exit = () => void window.__TAURI__?.core.invoke('bh_ambient_exit').catch(() => undefined);
const openPostcard = () => void window.__TAURI__?.core.invoke('bh_open', { surface: 'postcard' }).then(exit).catch(() => undefined);
addEventListener('keydown', (e) => {
  // A mouse cannot cross the screensaver-like motion guard to reach the corner button, so the
  // ambient entry is deliberately keyboard-first. Tab can still focus the button itself.
  if (settled() && !e.repeat && e.key.toLowerCase() === 'p') {
    e.preventDefault();
    openPostcard();
    return;
  }
  if (e.key === 'Tab') return;
  e.preventDefault();
  if (!settled() || (e.repeat && performance.now() - opened < 1500)) return;
  exit();
});
addEventListener('mousedown', (e) => {
  e.preventDefault();
  if (settled()) exit();
});
addEventListener('mousemove', (e) => {
  if (!settled()) return;
  if (!origin) origin = [e.screenX, e.screenY];
  else if (Math.hypot(e.screenX - origin[0], e.screenY - origin[1]) > 8) exit();
});
