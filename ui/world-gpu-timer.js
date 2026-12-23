// One query in flight, sampled at most four times per second. Poll only
// on demand: a static scene must not need another animation frame.
export function gpuTimer(renderer) {
    if (renderer.roveBackend !== 'webgl') return null;
    let gl, ext;
    try {
        gl = renderer.getContext();
        ext = gl.getExtension('EXT_disjoint_timer_query_webgl2');
    } catch { return null; }
    if (!ext) return null;

    let query = null, active = false, disabled = false, next = 0, last;
    function dispose() {
        disabled = true;
        last = undefined;
        try {
            if (active) gl.endQuery(ext.TIME_ELAPSED_EXT);
            if (query) gl.deleteQuery(query);
        } catch {}
        active = false;
        query = null;
    }
    function read() {
        if (!query || active) return last;
        try {
            const ready = gl.getQueryParameter(query, gl.QUERY_RESULT_AVAILABLE);
            if (gl.getParameter(ext.GPU_DISJOINT_EXT)) {
                last = undefined;
            } else if (!ready) {
                return last;
            } else {
                const ns = gl.getQueryParameter(query, gl.QUERY_RESULT);
                last = Number.isFinite(ns) && ns >= 0 && ns <= 1e9 ? ns / 1e6 : undefined;
            }
            gl.deleteQuery(query);
            query = null;
        } catch { dispose(); }
        return last;
    }
    return {
        read, dispose,
        begin(now) {
            if (disabled || now < next) return;
            next = now + 250;
            read();
            if (disabled || query) return;
            try {
                if (gl.isContextLost() || gl.getQuery(ext.TIME_ELAPSED_EXT, gl.CURRENT_QUERY)) return;
                query = gl.createQuery();
                if (!query) return;
                gl.beginQuery(ext.TIME_ELAPSED_EXT, query);
                active = true;
            } catch { dispose(); }
        },
        end() {
            if (!active) return;
            active = false;
            try { gl.endQuery(ext.TIME_ELAPSED_EXT); } catch { dispose(); }
        }
    };
}
