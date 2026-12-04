(() => {
  'use strict';
  const dialog = document.getElementById('settings-dialog');
  const launcher = document.getElementById('settings');
  const list = dialog.querySelector('[role="tablist"]');
  const tabs = Array.from(list.querySelectorAll('[role="tab"]'));
  const picker = document.getElementById('settings-category');
  const content = dialog.querySelector('.settings-body');
  const webMix = document.getElementById('web-mix-settings');
  const storageKey = 'lummix-settings-category';
  let updateSeen = false;

  for (const tab of tabs) {
    picker.add(new Option(tab.textContent.trim(), tab.dataset.category));
  }

  function tabFor(category) {
    return tabs.find(tab => tab.dataset.category === category);
  }

  function setTabStop(target) {
    for (const tab of tabs) tab.tabIndex = tab === target ? 0 : -1;
  }

  function select(tab, opening = false) {
    const category = tab.dataset.category;
    const previous = dialog.dataset.category;
    setTabStop(tab);
    if (category === previous && !opening) return;
    dialog.dataset.category = category;
    for (const item of tabs) {
      const active = item === tab;
      item.setAttribute('aria-selected', String(active));
      document.getElementById(item.getAttribute('aria-controls')).hidden = !active;
    }
    picker.value = category;
    content.scrollTop = 0;
    try { sessionStorage.setItem(storageKey, category); } catch {}
    if (dialog.open) {
      dialog.dispatchEvent(new CustomEvent('lummix-settings-category', {
        bubbles: true, detail: {category, previous, opening}
      }));
    }
  }

  let saved;
  try { saved = sessionStorage.getItem(storageKey); } catch {}
  select(tabFor(saved) || tabs[0]);
  picker.addEventListener('change', () => select(tabFor(picker.value)));
  for (const tab of tabs) tab.addEventListener('click', () => select(tab));

  // Moving through the rail should never start a device scan; Enter or Space opens a page.
  list.addEventListener('keydown', event => {
    const index = tabs.indexOf(event.target);
    if (index < 0) return;
    let next;
    switch (event.key) {
      case 'ArrowDown': next = (index + 1) % tabs.length; break;
      case 'ArrowUp': next = (index + tabs.length - 1) % tabs.length; break;
      case 'Home': next = 0; break;
      case 'End': next = tabs.length - 1; break;
      default: return;
    }
    event.preventDefault();
    setTabStop(tabs[next]);
    tabs[next].focus();
  });
  list.addEventListener('focusout', event => {
    if (!list.contains(event.relatedTarget)) setTabStop(tabFor(dialog.dataset.category));
  });

  function opened() {
    if (!dialog.open) return;
    const updateAvailable = launcher.hasAttribute('data-update');
    const category = updateAvailable && !updateSeen ? 'application' : dialog.dataset.category;
    updateSeen = updateAvailable;
    const tab = tabFor(category);
    select(tab, true);
    (list.getClientRects().length ? tab : picker).focus();
  }
  new MutationObserver(opened).observe(dialog, {attributes: true, attributeFilter: ['open']});
  webMix.addEventListener('click', () => {
    launcher.click();
    queueMicrotask(() => {
      select(tabFor('audio'));
      document.getElementById('spotify-web-broadcast').focus();
    });
  });
  if (dialog.open) opened();
})();
