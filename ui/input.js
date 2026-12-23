/* Focused keyboard, mouse, touch and standard gamepad input for the local editor. */
(function (global) {
    'use strict';
    global.createKeyboardControls = function ({surface, label, key, onResult = () => {}, codes = null}) {
        const client = [...crypto.getRandomValues(new Uint8Array(16))].map(v => v.toString(16).padStart(2, '0')).join('');
        let sequence = 0, lease = null, connected = false, desired = false;
        let sending = false, attach = false, release = false, detach = false, heartbeat = false;
        let mapping = codes, disposed = false;
        const held = new Map(), buttons = new Map(), queue = [], listeners = [];
        const pads = new Map();
        const touches = new Map();
        const previousTouchAction = surface.style?.touchAction;
        if (surface.style) surface.style.touchAction = 'none';
        let padTimer = null;
        let padGeneration = 0;
        function drive(pad, stop = false) {
            if (!pad.actuator) return;
            const strongMagnitude = stop ? 0 : pad.strong;
            const weakMagnitude = stop ? 0 : pad.weak;
            if (!strongMagnitude && !weakMagnitude && !pad.running) return;
            pad.running = !!(strongMagnitude || weakMagnitude);
            try {
                const result = !pad.running && pad.actuator.reset
                    ? pad.actuator.reset()
                    : pad.actuator.playEffect('dual-rumble', {
                        duration: pad.running ? 750 : 0, strongMagnitude, weakMagnitude
                    });
                Promise.resolve(result).catch(() => {});
            } catch { /* The OS may revoke actuator access independently of input. */ }
        }
        function feedback(result, generation) {
            if (generation !== padGeneration || !desired || !connected || disposed || !focused()) return;
            for (const [i, pad] of pads) {
                const levels = result.haptic_motors?.['Gamepad' + (i + 1)];
                if (Number.isFinite(levels?.Large)) pad.strong = Math.max(0, Math.min(1, levels.Large));
                if (Number.isFinite(levels?.Small)) pad.weak = Math.max(0, Math.min(1, levels.Small));
                if (levels || (pad.running && Date.now() - pad.updated >= 400)) {
                    drive(pad);
                    pad.updated = Date.now();
                }
            }
        }
        const padButtons = ['ButtonA', 'ButtonB', 'ButtonX', 'ButtonY', 'ButtonL1', 'ButtonR1',
            'ButtonL2', 'ButtonR2', 'ButtonSelect', 'ButtonStart', 'ButtonL3', 'ButtonR3',
            'DPadUp', 'DPadDown', 'DPadLeft', 'DPadRight'];
        function stopPads() {
            padGeneration++;
            for (const pad of pads.values()) drive(pad, true);
            clearInterval(padTimer);
            padTimer = null;
            pads.clear();
        }
        function samplePads() {
            if (!desired || !lease || !focused() || disposed || !connected) return;
            let devices;
            try { devices = navigator.getGamepads(); }
            catch {
                for (const i of pads.keys()) enqueue({input_type: 'Gamepad' + (i + 1), phase: 'disconnect'});
                stopPads();
                return;
            }
            const quantize = n => Math.round(Math.max(-1, Math.min(1, Number.isFinite(n) ? n : 0)) * 255) / 255;
            for (let i = 0; i < 8 && desired; i++) {
                const pad = devices[i], input_type = 'Gamepad' + (i + 1);
                if (!pad?.connected || pad.mapping !== 'standard') {
                    if (pads.has(i)) {
                        drive(pads.get(i), true);
                        pads.delete(i);
                        padGeneration++;
                        enqueue({input_type, phase: 'disconnect'});
                    }
                    continue;
                }
                if (!pads.has(i)) {
                    const actuator = pad.vibrationActuator;
                    const dual_rumble = typeof actuator?.playEffect === 'function' &&
                        (actuator.effects?.includes('dual-rumble') ?? actuator.type === 'dual-rumble');
                    pads.set(i, Object.assign(Array(20).fill(0), {
                        actuator: dual_rumble ? actuator : null, strong: 0, weak: 0, running: false
                    }));
                    enqueue({input_type, phase: 'connect', buttons: Math.min(16, pad.buttons.length),
                        sticks: Math.min(2, Math.floor(pad.axes.length / 2)), dual_rumble});
                }
                const last = pads.get(i);
                if (!last) return;
                for (let j = 0; j < padButtons.length && desired; j++) {
                    const button = pad.buttons[j];
                    const analog = j === 6 || j === 7;
                    const value = analog ? Math.max(0, quantize(button?.value)) : Number(!!button?.pressed);
                    if (last[j] === value) continue;
                    const phase = !value ? 'end' : last[j] ? 'change' : 'begin';
                    last[j] = value;
                    enqueue({input_type, phase, key_code: padButtons[j], position: [0, 0, value]});
                }
                for (let j = 0; j < 4 && desired; j += 2) {
                    const x = quantize(pad.axes[j]), y = -quantize(pad.axes[j + 1]);
                    if (last[16+j] === x && last[17+j] === y) continue;
                    last[16+j] = x;
                    last[17+j] = y;
                    enqueue({input_type, phase: 'change', key_code: 'Thumbstick' + (1 + j/2), position: [x, y, 0]});
                }
            }
        }
        let mousePosition = null;
        const owns = target => target === surface || surface.contains(target);
        const focused = () => document.activeElement === surface && document.visibilityState !== 'hidden';
        function show(text) {
            label.textContent = text;
            surface.classList.toggle('active', desired && Boolean(lease));
            surface.setAttribute('aria-disabled', String(!connected));
        }
        function idle() { show(connected ? 'Click here to control · Esc to release' : 'Waiting for runtime'); }
        async function post(action, extra = {}, token = lease) {
            const generation = padGeneration;
            const body = {action, client_id: client, sequence: ++sequence, ...extra};
            if (action !== 'attach') body.lease = token;
            const controller = new AbortController();
            const timer = setTimeout(() => controller.abort(), 6000);
            try {
                const response = await fetch('/api/runtime/input', {
                    method: 'POST', headers: {'Content-Type': 'application/json', 'X-Console-Key': key},
                    body: JSON.stringify(body), signal: controller.signal, keepalive: true
                });
                const result = await response.json();
                if (!response.ok || !result.ok) throw new Error(result.error || 'Keyboard input unavailable');
                if (action === 'events' || action === 'heartbeat') feedback(result, generation);
                onResult(result);
                return result;
            } finally { clearTimeout(timer); }
        }
        function bestEffortDetach(token) {
            if (token) void post('detach', {}, token).catch(() => {});
        }
        function failed(error) {
            touches.clear();
            stopPads();
            const previous = lease;
            desired = false; lease = null; attach = release = detach = heartbeat = false;
            held.clear(); buttons.clear(); mousePosition = null; queue.length = 0;
            if (document.activeElement === surface) surface.blur();
            bestEffortDetach(previous);
            show(error.name === 'AbortError' ? 'Keyboard timed out · click to reconnect' : error.message);
        }
        function nextBatch() {
            // Keep a press and its release in separate native deliveries. Both
            // events retain the same InputObject without collapsing its state.
            const batch = [], keys = new Set();
            const identity = item => item.input_type === 'Touch' ? 'Touch:' + item.pointer_id :
                item.key_code ? (item.input_type || 'Keyboard') + ':' + item.key_code : item.input_type;
            while (queue.length && batch.length < 64 && !keys.has(identity(queue[0]))) {
                const item = queue.shift(); keys.add(identity(item)); batch.push(item);
            }
            return batch;
        }
        async function pump() {
            if (sending || !connected || disposed) return;
            sending = true;
            try {
                while (connected && !disposed) {
                    if (detach) {
                        detach = false;
                        if (lease) { const token = lease; lease = null; await post('detach', {}, token); }
                        idle();
                    } else if (release && lease) {
                        // A refocus can arrive while a press is in flight.
                        // Release the old controls before sending the new ones.
                        release = false;
                        await post('release');
                        if (!desired) idle();
                    } else if (attach) {
                        attach = false;
                        const result = await post('attach');
                        if (!connected || disposed) { bestEffortDetach(result.lease); break; }
                        lease = result.lease;
                        if (!lease) throw new Error('Keyboard backend did not attach');
                        if (!desired || !focused()) release = !detach;
                        else if (attach) continue;
                        else {
                            show('Controls active · Esc to release');
                            if (global.navigator?.getGamepads && padTimer === null) {
                                padTimer = setInterval(samplePads, 1000 / 30);
                                samplePads();
                            }
                        }
                    } else if (lease && desired && queue.length) {
                        await post('events', {events: nextBatch()});
                    } else if (lease && heartbeat) {
                        heartbeat = false; await post('heartbeat');
                    } else break;
                }
            } catch (error) { failed(error); }
            finally { sending = false; }
        }
        function relinquish({disconnect = false} = {}) {
            touches.clear();
            stopPads();
            desired = false; held.clear(); buttons.clear(); mousePosition = null; queue.length = 0; attach = false;
            const disconnectRequested = disconnect || detach;
            release = !disconnectRequested; detach = disconnectRequested; heartbeat = false;
            idle(); void pump();
        }
        function begin() {
            if (!connected || !mapping || !focused() || disposed || desired) return;
            desired = true; attach = true;
            if (!lease && !sending) release = detach = false;
            show('Connecting controls…'); void pump();
        }
        function listen(target, name, handler, options) {
            target.addEventListener(name, handler, options); listeners.push([target, name, handler, options]);
        }
        const mouseButtons = {0: 'MouseButton1', 1: 'MouseButton3', 2: 'MouseButton2'};
        const mouseEvent = event => event.isTrusted && (!event.pointerType || event.pointerType === 'mouse');
        function coordinates(event) {
            const x = event.clientX, y = event.clientY;
            return Number.isFinite(x) && Number.isFinite(y) ? [x, y] : null;
        }
        function enqueue(item) {
            if (item.input_type === 'Touch' && item.phase === 'change') {
                for (let i = queue.length - 1; i >= 0; i--) {
                    const pending = queue[i];
                    if (pending.input_type !== 'Touch' || pending.pointer_id !== item.pointer_id) continue;
                    if (pending.phase === 'change') { queue[i] = item; return; }
                    break;
                }
            }
            if (item.phase === 'change' && item.input_type?.startsWith('Gamepad')) {
                for (let i = queue.length - 1; i >= 0; i--) {
                    const pending = queue[i];
                    if (pending.input_type !== item.input_type) continue;
                    if (!pending.key_code) break;
                    if (pending.key_code !== item.key_code) continue;
                    if (pending.phase === 'change') { queue[i] = item; return; }
                    break;
                }
            }
            const previous = queue.at(-1);
            if (item.input_type === 'MouseMovement' && previous?.input_type === 'MouseMovement') {
                previous.position = item.position; previous.mouse_location = item.mouse_location;
                previous.delta = previous.delta.map((n, i) => n + item.delta[i]);
            } else queue.push(item);
            if (queue.length > 64) { failed(new Error('Input queue is full · click to reconnect')); return; }
            void pump();
        }
        function pointerItem(type, phase, point, delta = [0, 0, 0], z = 0) {
            return {input_type: type, phase, position: [...point, z], delta, mouse_location: [...point]};
        }
        function finger(event, phase) {
            if (!event.isTrusted || event.pointerType !== 'touch' || !connected) return;
            const pointer_id = event.pointerId;
            if (!Number.isInteger(pointer_id) || pointer_id < 0 || pointer_id > 0xffffffff) return;
            const previous = touches.get(pointer_id);
            if (phase === 'begin') {
                if (!desired || !focused()) { surface.focus(); begin(); return; }
                if (previous || touches.size >= 10) return;
            } else if (!previous) return;
            const position = phase === 'cancel' ? previous : coordinates(event) || previous;
            if (!position) return;
            event.preventDefault();
            if (phase === 'end' || phase === 'cancel') touches.delete(pointer_id);
            else touches.set(pointer_id, position);
            enqueue({input_type: 'Touch', pointer_id, phase, position});
        }
        listen(surface, 'pointerdown', e => finger(e, 'begin'));
        listen(document, 'pointermove', e => finger(e, 'change'));
        listen(document, 'pointerup', e => finger(e, 'end'));
        listen(document, 'pointercancel', e => finger(e, 'cancel'));
        listen(surface, 'lostpointercapture', e => finger(e, 'cancel'));
        listen(surface, 'pointerdown', event => {
            if (!mouseEvent(event) || !connected || !mouseButtons[event.button]) return;
            const wasFocused = desired && focused();
            if (!wasFocused) {
                if (event.button === 0) { surface.focus(); begin(); }
                return; // Activating the control area does not click through into a game action.
            }
            const point = coordinates(event); if (!point || buttons.has(event.button)) return;
            event.preventDefault(); mousePosition = point; buttons.set(event.button, mouseButtons[event.button]);
            enqueue(pointerItem(mouseButtons[event.button], 'begin', point));
        });
        listen(document, 'pointerup', event => {
            if (!mouseEvent(event) || !buttons.has(event.button)) return;
            const type = buttons.get(event.button); buttons.delete(event.button);
            const point = coordinates(event) || mousePosition || [0, 0]; mousePosition = point;
            event.preventDefault(); enqueue(pointerItem(type, 'end', point));
        });
        function cancelButton(button, point) {
            const type = buttons.get(button); if (!type) return;
            buttons.delete(button); enqueue(pointerItem(type, 'cancel', point));
        }
        listen(document, 'pointercancel', event => {
            if (!mouseEvent(event)) return;
            const point = coordinates(event) || mousePosition || [0, 0]; mousePosition = point;
            if (buttons.has(event.button)) cancelButton(event.button, point);
            else for (const button of [...buttons.keys()]) cancelButton(button, point);
        });
        listen(document, 'pointermove', event => {
            if (!mouseEvent(event) || !desired || !focused() || (!owns(event.target) && buttons.size === 0)) return;
            const point = coordinates(event); if (!point) return;
            if (Number.isInteger(event.buttons) && event.buttons >= 0) {
                const masks = {0: 1, 1: 4, 2: 2};
                for (const button of [...buttons.keys()]) if (!(event.buttons & masks[button])) cancelButton(button, point);
            }
            const delta = mousePosition ? [point[0] - mousePosition[0], point[1] - mousePosition[1], 0] : [0, 0, 0];
            mousePosition = point;
            enqueue(pointerItem('MouseMovement', 'change', point, delta));
        });
        listen(surface, 'wheel', event => {
            if (!event.isTrusted || !desired || !focused() || event.ctrlKey || !Number.isFinite(event.deltaY) || !event.deltaY) return;
            const point = coordinates(event); if (!point) return;
            // Discrete wheel adapter: one vertical DOM wheel event is one step;
            // upward is positive, matching Roblox MouseWheel.Position.Z.
            const step = -Math.sign(event.deltaY); mousePosition = point;
            event.preventDefault(); enqueue(pointerItem('MouseWheel', 'change', point, [0, 0, step], step));
        }, {passive: false});
        listen(surface, 'contextmenu', event => {
            if (event.isTrusted && desired && focused()) event.preventDefault();
        });
        listen(surface, 'auxclick', event => {
            if (event.isTrusted && desired && focused()) event.preventDefault();
        });
        listen(surface, 'focus', () => { begin(); });
        listen(surface, 'blur', () => { relinquish(); });
        listen(document, 'keydown', event => {
            if (!event.isTrusted || !owns(event.target) || !desired || !focused()) return;
            if (event.code === 'Escape' || event.metaKey || event.code === 'MetaLeft' || event.code === 'MetaRight') {
                if (event.code === 'Escape') event.preventDefault();
                relinquish(); surface.blur(); return;
            }
            if (event.isComposing || event.repeat || held.has(event.code)) return;
            const code = mapping[event.code]; if (!code) return;
            event.preventDefault(); held.set(event.code, code);
            enqueue({phase: 'begin', key_code: code});
        });
        listen(document, 'keyup', event => {
            if (!event.isTrusted || !held.has(event.code)) return;
            const code = held.get(event.code); held.delete(event.code); event.preventDefault();
            enqueue({phase: 'end', key_code: code});
        });
        listen(window, 'blur', () => { relinquish(); if (document.activeElement === surface) surface.blur(); });
        listen(document, 'visibilitychange', () => {
            if (document.visibilityState === 'hidden') {
                relinquish({disconnect: true}); if (document.activeElement === surface) surface.blur();
            }
        });
        listen(window, 'pagehide', () => {
            touches.clear();
            stopPads();
            const token = lease; desired = false; lease = null; held.clear(); buttons.clear(); mousePosition = null; queue.length = 0;
            attach = release = detach = heartbeat = false;
            bestEffortDetach(token); // The owner-thread expiry covers lost unload requests.
        });
        const interval = setInterval(() => {
            if (connected && lease && document.visibilityState !== 'hidden') { heartbeat = true; void pump(); }
        }, 500);
        const ready = mapping ? Promise.resolve() : fetch('/keyboard-codes.json', {cache: 'no-store'})
            .then(response => { if (!response.ok) throw new Error('Keyboard mapping unavailable'); return response.json(); })
            .then(value => { mapping = value; begin(); })
            .catch(error => { show(error.message); });
        idle();
        return {
            ready, owns,
            get active() { return desired; },
            setConnected(value) {
                value = Boolean(value);
                if (connected === value) return;
                connected = value;
                if (!value) {
                    touches.clear();
                    stopPads();
                    const token = lease; lease = null; desired = false; held.clear(); buttons.clear(); mousePosition = null; queue.length = 0;
                    attach = release = detach = heartbeat = false; bestEffortDetach(token);
                    if (document.activeElement === surface) surface.blur();
                }
                idle();
            },
            destroy() {
                touches.clear();
                if (surface.style) surface.style.touchAction = previousTouchAction;
                stopPads();
                const token = lease; disposed = true; desired = false; lease = null; held.clear(); buttons.clear(); mousePosition = null; queue.length = 0;
                clearInterval(interval);
                for (const [target, name, handler, options] of listeners) target.removeEventListener(name, handler, options);
                bestEffortDetach(token);
            }
        };
    };
})(globalThis);
