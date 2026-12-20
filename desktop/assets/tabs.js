// Runs in the workers and pages of extensions. See `tabs_script` in src/extensions.rs.
(numbers => {
    if (globalThis.ternTabs) return ternTabs(numbers);
    const tabs = globalThis.chrome?.tabs;
    if (!tabs) return;

    // Chromium says our tabs are in no window. Extensions expect one, so this is it.
    const WINDOW = 1;
    const CURRENT = chrome.windows?.WINDOW_ID_CURRENT ?? -2;
    const get = tabs.get.bind(tabs);
    let active = 0, ids = [], known = null;

    const both = make => (...all) => {
        const done = typeof all.at(-1) == 'function' ? all.pop() : null;
        const answer = make(...all);
        if (!done) return answer;
        answer.then(done);
    };
    const ours = tab => {
        const index = ids.indexOf(tab.id);
        return index < 0 ? tab : {...tab, index, windowId: WINDOW, active: tab.id == active, highlighted: tab.id == active, selected: tab.id == active};
    };
    const fits = (url, pattern) => {
        let at = 0;
        return pattern == '<all_urls>' || pattern.split('*').every((part, i, all) => {
            const found = url.indexOf(part, at);
            if (found < 0 || i == 0 && found > 0) return false;
            at = found + part.length;
            return i < all.length - 1 || url.endsWith(part);
        });
    };
    const find = async (want = {}) => (await Promise.all(ids.map(id => get(id).catch(() => null))))
        .filter(Boolean)
        .map(ours)
        .filter(tab => ['active', 'highlighted', 'status', 'audible', 'pinned', 'index'].every(k => want[k] === undefined || want[k] === tab[k]))
        .filter(() => want.windowId === undefined || [WINDOW, CURRENT].includes(want.windowId))
        .filter(tab => !want.url || [want.url].flat().some(p => fits(tab.url || '', p)));
    const browser = async (id, want = typeof id == 'object' ? id : {}) => ({
        id: WINDOW, focused: true, type: 'normal', state: 'normal', incognito: false, alwaysOnTop: false,
        ...want?.populate ? {tabs: await find()} : {},
    });

    tabs.query = both(find);
    tabs.get = (id, done) => {
        // The callback way, so that a wrong number still ends up in lastError.
        if (done) return get(id, tab => done(tab && ours(tab)));
        return get(id).then(ours);
    };
    // Chromium knows no window or place to put it in. Tern has its own idea of both.
    const create = tabs.create.bind(tabs);
    tabs.create = both(({windowId, openerTabId, index, ...want} = {}) => create(want));
    if (chrome.windows) {
        for (const name of ['getCurrent', 'getLastFocused', 'get']) chrome.windows[name] = both(browser);
        chrome.windows.getAll = both(async want => [await browser(want)]);
    }

    // What only Tern can do. It checks if the extension may. See `Ask` in src/extensions.rs.
    const waiting = new Map();
    let count = 0;
    const ask = async what => {
        for (let i = 0; i < 40 && !globalThis.ternAsk; i++) await new Promise(next => setTimeout(next, 50));
        return new Promise((resolve, reject) => {
            waiting.set(++count, {resolve, reject});
            ternAsk(JSON.stringify({...what, call: count}));
        });
    };
    globalThis.ternAnswer = (call, error, value) => {
        const {resolve, reject} = waiting.get(call) || {};
        waiting.delete(call);
        if (error) reject?.(new Error(error)); else resolve?.(value);
    };
    tabs.captureVisibleTab = both(async (...all) => {
        const {format, quality} = all.find(part => part && typeof part == 'object') || {};
        return ask({capture: format == 'png' ? 'png' : 'jpeg', quality: quality ?? 92});
    });
    if (chrome.permissions?.request) {
        // Chromium's question hangs from a window that is hidden until Tern brings it up.
        const request = chrome.permissions.request.bind(chrome.permissions);
        chrome.permissions.request = both(async want => {
            await ask({question: true});
            return request(want).finally(() => ask({question: false}));
        });
    }
    if (chrome.sidePanel) {
        chrome.sidePanel.open = both(async want => {
            const {path} = await chrome.sidePanel.getOptions({tabId: want?.tabId || active || undefined});
            if (!path) throw new Error('No side panel to open');
            return ask({panel: new URL(path, location.origin).href});
        });
    }

    let turn = Promise.resolve();
    const change = async numbers => {
        const before = active;
        active = numbers[0] || 0;
        ids = numbers.filter(Boolean).sort((a, b) => a - b);
        const [old, now] = [known, new Map((await find()).map(tab => [tab.id, tab]))];
        known = now;
        if (!old) return;
        for (const id of old.keys()) {
            if (!now.has(id)) tabs.onRemoved.dispatch(id, {windowId: WINDOW, isWindowClosing: false});
        }
        for (const [id, tab] of now) {
            const last = old.get(id);
            if (!last) tabs.onCreated.dispatch(tab);
            const changed = {};
            for (const key of ['status', 'url', 'title', 'favIconUrl', 'audible']) {
                if (tab[key] !== undefined && tab[key] !== last?.[key]) changed[key] = tab[key];
            }
            if (Object.keys(changed).length) tabs.onUpdated.dispatch(id, changed, tab);
        }
        if (active && active != before) tabs.onActivated.dispatch({tabId: active, windowId: WINDOW});
    };
    globalThis.ternTabs = numbers => { turn = turn.then(() => change(numbers)).catch(() => {}); };
    // The list is there at once, for a script that asks before anything else has happened.
    active = numbers[0] || 0;
    ids = numbers.filter(Boolean).sort((a, b) => a - b);
    ternTabs(numbers);
});
