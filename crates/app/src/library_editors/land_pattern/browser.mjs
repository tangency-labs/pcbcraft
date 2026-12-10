// The worker imports the same Trunk build as the UI. Never fall back to a UI-thread check.
export function startLandCheck(payload) {
    const wasm = [...document.querySelectorAll('link[rel="preload"][type="application/wasm"]')]
        .find(link => /_bg\.wasm$/.test(new URL(link.href).pathname));
    const module = [...document.querySelectorAll('link[rel="modulepreload"]')]
        .find(link => link.href === wasm?.href.replace(/_bg\.wasm$/, '.js'));
    if (!wasm || !module) throw new Error('Land check worker module is unavailable.');
    const source = `import init, { pcbcraft_land_check } from ${JSON.stringify(module.href)};
        self.onmessage = async ({data}) => {
            try {
                await init({module_or_path: ${JSON.stringify(wasm.href)}});
                self.postMessage({reply: pcbcraft_land_check(data)});
            } catch (e) { self.postMessage({error: String(e)}); }
        };`;
    const url = URL.createObjectURL(new Blob([source], {type: 'text/javascript'}));
    let worker;
    try { worker = new Worker(url, {type: 'module'}); }
    catch (error) { URL.revokeObjectURL(url); throw error; }
    let cancel;
    const promise = new Promise((resolve, reject) => {
        let active = true;
        const finish = (success, result) => {
            if (!active) return;
            active = false;
            clearTimeout(timer);
            worker.terminate();
            URL.revokeObjectURL(url);
            if (success) resolve(result); else reject(String(result));
        };
        const timer = setTimeout(() => finish(false, 'Land check worker timed out.'), 30000);
        cancel = () => finish(false, 'Land check canceled.');
        worker.onmessage = ({data}) => finish(typeof data.reply === 'string', data.reply ?? data.error);
        worker.onerror = event => { event.preventDefault(); finish(false, event.message); };
        worker.onmessageerror = () => finish(false, 'Unreadable land check response.');
        try { worker.postMessage(payload); } catch (e) { finish(false, e); }
    });
    return {promise, cancel};
}
