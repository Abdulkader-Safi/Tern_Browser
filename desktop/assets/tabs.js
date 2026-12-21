// Runs in the workers and pages of extensions. See `tabs_script` in src/extensions.rs.
(state => {
    if (globalThis.ternTabs) return ternTabs(state);
    const tabs = globalThis.chrome?.tabs;
    if (!tabs) return;

    // Chromium says our tabs are in no window. Extensions expect one, so this is it.
    const WINDOW = 1;
    const CURRENT = chrome.windows?.WINDOW_ID_CURRENT ?? -2;
    const get = tabs.get.bind(tabs);
    let active = 0, ids = [], known = null;
    // Tab groups, which Chromium cannot make for tabs in no window. Tern keeps them.
    const NONE = -1;
    let groups = new Map(), member = new Map();

    const both = make => (...all) => {
        const done = typeof all.at(-1) == 'function' ? all.pop() : null;
        const answer = make(...all);
        if (!done) return answer;
        answer.then(done);
    };
    const ours = tab => {
        const index = ids.indexOf(tab.id);
        return index < 0 ? tab : {...tab, index, windowId: WINDOW, active: tab.id == active, highlighted: tab.id == active, selected: tab.id == active, groupId: member.get(tab.id) ?? NONE};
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
        .filter(tab => ['active', 'highlighted', 'status', 'audible', 'pinned', 'index', 'groupId'].every(k => want[k] === undefined || want[k] === tab[k]))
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

    const event = () => {
        const all = new Set();
        return {addListener: f => all.add(f), removeListener: f => all.delete(f), hasListener: f => all.has(f), hasListeners: () => all.size > 0, dispatch: (...a) => all.forEach(f => f(...a))};
    };
    const COLORS = ['grey', 'blue', 'red', 'yellow', 'green', 'pink', 'purple', 'cyan', 'orange'];
    // Chromium has it for extensions with the tabGroups permission. The others only get `groupId`.
    const tabGroups = globalThis.chrome.tabGroups || {};
    // Chromium's own events if it has them, since a worker may listen before this runs.
    Object.assign(tabGroups, {
        TAB_GROUP_ID_NONE: NONE,
        Color: Object.fromEntries(COLORS.map(c => [c.toUpperCase(), c])),
        ...Object.fromEntries(['onCreated', 'onUpdated', 'onRemoved', 'onMoved'].map(name => [name, tabGroups[name] || event()])),
    });
    const group = id => {
        const found = groups.get(id);
        if (!found) throw new Error(`No group with id: ${id}.`);
        return {...found};
    };
    // Tern keeps the groups, and the next list from it shows what changed.
    const until = async done => {
        for (let i = 0; i < 40 && !done(); i++) await new Promise(next => setTimeout(next, 50));
    };
    tabGroups.get = both(async id => group(id));
    tabGroups.query = both(async (want = {}) => [...groups.values()].filter(g => Object.keys(want).every(k => k == 'windowId' ? [WINDOW, CURRENT].includes(want[k]) : g[k] === want[k])).map(g => ({...g})));
    tabGroups.update = both(async (id, change = {}) => {
        group(id);
        await ask({update: id, change});
        await until(() => Object.keys(change).every(k => !['title', 'color', 'collapsed'].includes(k) || groups.get(id)?.[k] === change[k]));
        return group(id);
    });
    // ponytail: Tern decides where a group goes.
    tabGroups.move = both(async id => group(id));
    tabs.group = both(async ({tabIds, groupId} = {}) => {
        const list = [tabIds].flat();
        for (const id of list) {
            if (!ids.includes(id)) throw new Error(`No tab with id: ${id}.`);
        }
        if (groupId !== undefined) group(groupId);
        const id = Number(await ask({group: {tabIds: list, groupId}}));
        await until(() => groups.has(id) && list.every(tab => member.get(tab) === id));
        return id;
    });
    tabs.ungroup = both(async tabIds => {
        const list = [tabIds].flat();
        await ask({ungroup: list});
        await until(() => list.every(tab => !member.has(tab)));
    });

    // The side panel is a page of its own in Tern, so Chromium calls it a tab. Chrome gives a
    // side panel no tab, and some extensions only answer their panel when it has none.
    // ponytail: a panel is known by its address, so a tab showing that same page passes too.
    const runtime = chrome.runtime, sidePanel = chrome.sidePanel;
    const panels = new Set([runtime.getManifest?.().side_panel?.default_path]);
    if (sidePanel?.setOptions) {
        const setOptions = sidePanel.setOptions.bind(sidePanel);
        sidePanel.setOptions = (options, ...rest) => (options?.path && panels.add(options.path), setOptions(options, ...rest));
    }
    const isPanel = url => {
        try {
            const at = new URL(url);
            return at.origin == location.origin && [...panels].some(p => p && new URL(p, location.origin).pathname == at.pathname);
        } catch {
            return false;
        }
    };
    const untab = sender => {
        if (sender?.tab && isPanel(sender.url)) delete sender.tab;
        return sender;
    };
    for (const [event, fix] of [[runtime.onMessage, f => (m, sender, reply) => f(m, untab(sender), reply)],
                                [runtime.onConnect, f => port => (untab(port.sender), f(port))]]) {
        if (!event) continue;
        const wrapped = new WeakMap(), add = event.addListener.bind(event), remove = event.removeListener.bind(event), has = event.hasListener.bind(event);
        event.addListener = f => {
            if (!wrapped.has(f)) wrapped.set(f, fix(f));
            add(wrapped.get(f));
        };
        event.removeListener = f => remove(wrapped.get(f) ?? f);
        event.hasListener = f => has(wrapped.get(f) ?? f);
    }
    if (runtime.getContexts) {
        const getContexts = runtime.getContexts.bind(runtime);
        runtime.getContexts = both(async (filter = {}) => {
            const types = filter.contextTypes;
            const all = await getContexts({...filter, contextTypes: types && [...new Set([...types, 'TAB'])]});
            return all.map(c => c.contextType == 'TAB' && isPanel(c.documentUrl) ? {...c, contextType: 'SIDE_PANEL', tabId: -1} : c)
                .filter(c => !types || types.includes(c.contextType));
        });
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
    const take = ({numbers, groups: all = [], member: pairs = []}) => {
        active = numbers[0] || 0;
        ids = numbers.filter(Boolean).sort((a, b) => a - b);
        const before = groups;
        groups = new Map(all.map(g => [g.id, {...g, windowId: WINDOW}]));
        member = new Map(pairs);
        return before;
    };
    const change = async state => {
        const [before, oldGroups] = [active, take(state)];
        const [old, now] = [known, new Map((await find()).map(tab => [tab.id, tab]))];
        known = now;
        if (!old) return;
        for (const [id, g] of groups) {
            const last = oldGroups.get(id);
            if (!last) tabGroups.onCreated.dispatch({...g});
            else if (['title', 'color', 'collapsed'].some(k => g[k] !== last[k])) tabGroups.onUpdated.dispatch({...g});
        }
        for (const id of old.keys()) {
            if (!now.has(id)) tabs.onRemoved.dispatch(id, {windowId: WINDOW, isWindowClosing: false});
        }
        for (const [id, tab] of now) {
            const last = old.get(id);
            if (!last) tabs.onCreated.dispatch(tab);
            const changed = {};
            for (const key of ['status', 'url', 'title', 'favIconUrl', 'audible', 'groupId']) {
                if (tab[key] !== undefined && tab[key] !== last?.[key] && (last || key != 'groupId')) changed[key] = tab[key];
            }
            if (Object.keys(changed).length) tabs.onUpdated.dispatch(id, changed, tab);
        }
        for (const [id, g] of oldGroups) {
            if (!groups.has(id)) tabGroups.onRemoved.dispatch({...g});
        }
        if (active && active != before) tabs.onActivated.dispatch({tabId: active, windowId: WINDOW});
    };
    globalThis.ternTabs = state => { turn = turn.then(() => change(state)).catch(() => {}); };
    // The list is there at once, for a script that asks before anything else has happened.
    take(state);
    ternTabs(state);
});
