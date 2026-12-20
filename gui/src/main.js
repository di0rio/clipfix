// clipfix UI: static, no framework. All file-derived text goes through textContent.
const { invoke } = window.__TAURI__.core;
const { listen } = window.__TAURI__.event;

const $ = (sel) => document.querySelector(sel);
const MONTHS = ["jan", "fev", "mar", "abr", "mai", "jun", "jul", "ago", "set", "out", "nov", "dez"];
const FFMPEG_URL = "https://ffmpeg.org/download.html";

const state = {
	folder: null,
	clips: new Map(), // path -> clip
	cards: new Map(), // path -> element
	minId: 1, // scan events older than this belong to a scan we dropped
	maxSeen: 0,
	filter: "all",
	selected: null,
	view: "library",
	autofix: false,
	ffmpeg: true,
	undo: [], // [{ items: [{ path, outDir, outputs }] }]
	queue: 0,
	batch: null, // { done, total } while "Corrigir tudo" runs
	flash: new Set(),
	cut: false, // detail player shows the cortado output instead of the original
};

const { convertFileSrc } = window.__TAURI__.core;
const ICON_PLAY = '<svg viewBox="0 0 16 16" width="14" height="14" fill="currentColor" aria-hidden="true"><path d="M4 2.5v11l9-5.5z"/></svg>';
const ICON_PAUSE = '<svg viewBox="0 0 16 16" width="14" height="14" fill="currentColor" aria-hidden="true"><path d="M4 2.5h3v11H4zM9 2.5h3v11H9z"/></svg>';
const ICON_FULL = '<svg viewBox="0 0 16 16" width="14" height="14" fill="none" stroke="currentColor" stroke-width="1.5" aria-hidden="true"><path d="M2 6V2h4M10 2h4v4M14 10v4h-4M6 14H2v-4"/></svg>';
let player = null; // the detail <video>, released on every re-render

function el(tag, cls, text) {
	const e = document.createElement(tag);
	if (cls) e.className = cls;
	if (text !== undefined) e.textContent = text;
	return e;
}

// ---------- formatting ----------

const fmtSecs = (s) => s.toFixed(1).replace(".", ",");
function fmtTime(s, decimals = false) {
	const m = Math.floor(s / 60);
	const rest = s - m * 60;
	const sec = decimals ? rest.toFixed(1).replace(".", ",").padStart(4, "0") : String(Math.floor(rest)).padStart(2, "0");
	return `${m}:${sec}`;
}
const fmtClock = (ms) => new Date(ms).toLocaleTimeString("pt-BR", { hour: "2-digit", minute: "2-digit" });
function dayKey(ms) {
	const d = new Date(ms);
	return `${d.getFullYear()}-${d.getMonth()}-${d.getDate()}`;
}
function dayLabel(ms) {
	const d = new Date(ms);
	const now = new Date();
	if (dayKey(ms) === dayKey(now.getTime())) return "Hoje";
	if (dayKey(ms) === dayKey(now.getTime() - 86400000)) return "Ontem";
	const label = `${d.getDate()} ${MONTHS[d.getMonth()]}`;
	return d.getFullYear() === now.getFullYear() ? label : `${label} ${d.getFullYear()}`;
}

// ---------- clip model ----------

function status(c) {
	if (c.loading) return "loading";
	if (c.cutting) return "cutting";
	if (c.fixed) return "fixed";
	if (c.scanError) return "error";
	if (c.unsupported) return "other";
	return c.badCount > 0 ? "corrupt" : "clean";
}
const cuttable = (c) => status(c) === "corrupt" && c.trimStart != null;
const lostPct = (c) => (c.duration > 0 ? Math.min(100, (c.lost / c.duration) * 100) : 0);
const matches = (c) => state.filter === "all" || (!c.loading && status(c) === state.filter) || (state.filter === "corrupt" && c.cutting);

function upsert(info) {
	const prev = state.clips.get(info.path);
	const c = { ...prev, ...info, scanError: info.error, loading: false, fixed: info.alreadyFixed, cutting: false };
	if (prev && prev.created) c.created = prev.created;
	state.clips.set(info.path, c);
	return c;
}

// ---------- cards ----------

function buildCard(path) {
	const card = el("article", "card");
	card.tabIndex = 0;
	card.dataset.path = path;
	const thumb = el("div", "thumb");
	thumb.append(el("img"), el("span", "badge"));
	const chip = el("button", "chip", "Cortar");
	chip.type = "button";
	chip.addEventListener("click", (e) => {
		e.stopPropagation();
		cutOne(path);
	});
	thumb.append(chip);
	const bar = el("div", "bar");
	bar.append(el("i", "hatch"));
	const meta = el("div", "meta");
	meta.append(el("span", "name mono ellipsis"), el("span", "sub mono"));
	card.append(thumb, bar, meta);
	card.addEventListener("click", () => select(path));
	return card;
}

function badgeFor(c, s) {
	if (s === "corrupt") return { text: `−${fmtSecs(c.lost)} s`, outline: false };
	if (s === "cutting") return { text: "Cortando", outline: false };
	if (s === "fixed") return { text: "Corrigido", outline: true };
	if (s === "clean") return { text: "Limpo", outline: true };
	return { text: s === "error" ? "Erro" : "Sem suporte", outline: true };
}

function updateCard(path) {
	const c = state.clips.get(path);
	let card = state.cards.get(path);
	if (!c) return;
	if (!card) {
		card = buildCard(path);
		state.cards.set(path, card);
	}
	const s = status(c);
	card.className = `card ${s}`;
	if (state.flash.has(path)) card.classList.add("flash");
	card.setAttribute("aria-selected", String(state.selected === path));
	card.querySelector(".name").textContent = c.name || path;
	card.querySelector(".name").title = c.name || path;
	if (s === "loading") return;

	const img = card.querySelector("img");
	if (c.thumb) {
		if (img.src !== c.thumb) img.src = c.thumb;
		img.alt = "";
	} else {
		img.removeAttribute("src");
	}
	const b = badgeFor(c, s);
	const badge = card.querySelector(".badge");
	badge.textContent = b.text;
	badge.className = b.outline ? "badge outline mono" : "badge mono";
	card.querySelector(".chip").hidden = s !== "corrupt" || !cuttable(c);
	const hatch = s === "corrupt" || s === "cutting" ? lostPct(c) : 0;
	card.querySelector(".bar").style.setProperty("--lost", String(hatch / 100));
	card.querySelector(".sub").textContent = `${fmtTime(c.duration)} · ${fmtClock(c.modified)} · ${c.codec.toUpperCase()}`;
	let err = card.querySelector(".err");
	const msg = c.scanError || c.fixError;
	if (msg) {
		if (!err) card.append((err = el("p", "err")));
		err.textContent = msg;
	} else if (err) {
		err.remove();
	}
}

// ---------- list ----------

let renderQueued = false;
function scheduleRender() {
	if (renderQueued) return;
	renderQueued = true;
	requestAnimationFrame(() => {
		renderQueued = false;
		renderList();
	});
}

function counts() {
	const n = { all: 0, corrupt: 0, fixed: 0, clean: 0 };
	for (const c of state.clips.values()) {
		if (c.loading) continue;
		n.all++;
		const s = status(c);
		if (s === "corrupt" || s === "cutting") n.corrupt++;
		else if (s in n) n[s]++;
	}
	return n;
}

function renderChrome() {
	const n = counts();
	for (const tab of document.querySelectorAll(".tab")) {
		tab.querySelector(".count").textContent = n[tab.dataset.filter];
		tab.setAttribute("aria-selected", String(tab.dataset.filter === state.filter));
	}
	const loading = [...state.clips.values()].filter((c) => c.loading).length;
	const total = state.clips.size;
	$("#scan-status").textContent = loading ? `Escaneando ${total - loading} de ${total}` : "";
	const todo = [...state.clips.values()].filter(cuttable).length;
	const btn = $("#btn-all");
	btn.disabled = !!state.batch || todo === 0;
	btn.textContent = state.batch ? `Corrigindo ${state.batch.done} de ${state.batch.total}` : "Corrigir tudo";
	$("#folder").textContent = state.folder || "Clips avulsos";
	$("#folder").title = state.folder || "";
	$("#btn-folder").textContent = state.folder ? "Trocar pasta" : "Escolher pasta";

	const loaded = n.all;
	const showAllClean = loaded > 0 && !loading && n.corrupt === 0 && n.fixed === 0;
	const note = $("#all-clean");
	note.hidden = !showAllClean;
	note.textContent = `Nenhum clip corrompido${state.folder ? ` em ${state.folder}` : ""}.`;

	renderStatusBar();
	$("#view-empty").hidden = !(state.view === "library" && !state.folder && state.clips.size === 0);
	$("#view-library").hidden = !(state.view === "library" && (state.folder || state.clips.size > 0));
	$("#view-settings").hidden = state.view !== "settings";
	$("#set-out").textContent = state.folder ? `${state.folder}\\cortado` : "cortado\\ ao lado de cada clip";
	$("#app").classList.toggle("no-detail", $("#view-library").hidden);
	$("#nav-library").setAttribute("aria-current", state.view === "library" ? "page" : "false");
	$("#nav-settings").setAttribute("aria-current", state.view === "settings" ? "page" : "false");
	$("#nav-autofix").setAttribute("aria-checked", String(state.autofix));
	$("#nav-autofix-state").textContent = state.autofix ? "on" : "off";
	$("#nav-autofix-state").style.color = state.autofix ? "var(--text)" : "";
}

function renderStatusBar() {
	$("#status-text").textContent = state.autofix
		? `auto-fix on · vigiando ${state.folder} · ${state.queue} na fila`
		: "auto-fix off";
}

let order = []; // paths in on-screen order, for the arrow keys

function renderList() {
	const focused = document.activeElement?.dataset?.path;
	const list = [...state.clips.values()].filter(matches);
	const loaded = list.filter((c) => !c.loading).sort((a, b) => b.modified - a.modified);
	const sections = [];
	let current = null;
	for (const c of loaded) {
		const key = dayKey(c.modified);
		if (!current || current.key !== key) {
			current = { key, el: el("section", "group"), grid: el("div", "grid") };
			current.el.append(el("h3", "", dayLabel(c.modified)), current.grid);
			sections.push(current.el);
		}
		updateCard(c.path);
		current.grid.append(state.cards.get(c.path));
	}
	const skeletons = list.filter((c) => c.loading);
	if (skeletons.length) {
		const sec = el("section", "group");
		const grid = el("div", "grid");
		for (const c of skeletons) {
			updateCard(c.path);
			grid.append(state.cards.get(c.path));
		}
		sec.append(grid);
		sections.push(sec);
	}
	$("#groups").replaceChildren(...sections);
	order = loaded.map((c) => c.path);
	for (const path of [...state.cards.keys()]) if (!state.clips.has(path)) state.cards.delete(path);

	const anyLoading = skeletons.length > 0;
	const empty = list.length === 0 && !anyLoading;
	$("#none").hidden = !empty;
	if (empty) {
		const filtered = state.filter !== "all";
		$("#none-text").textContent = filtered ? "Nenhum clip aqui" : `Nenhum clip em ${state.folder || "esta lista"}`;
		$("#btn-clear").hidden = !filtered;
	}
	renderChrome();
	if (focused) state.cards.get(focused)?.focus({ preventScroll: true });
}

function setFilter(f) {
	state.filter = f;
	renderList();
}

// ---------- detail panel ----------

function releasePlayer() {
	if (!player) return;
	player.pause();
	player.removeAttribute("src");
	player.load(); // drops the file handle so undo can delete the output
	player = null;
}

const togglePlay = (v) => (v.paused ? v.play().catch(() => {}) : v.pause());

// Custom player controls: the native ones make WebView2 swallow every key event.
function buildPlayer(c, video, bar) {
	video.tabIndex = -1;
	const box = el("div", "pbox");
	// Clicks must never move keyboard focus into the player.
	box.addEventListener("mousedown", (e) => e.preventDefault());

	const play = el("button", "ibtn");
	play.type = "button";
	const time = el("span", "time mono");
	const full = el("button", "ibtn");
	full.type = "button";
	full.innerHTML = ICON_FULL;
	full.setAttribute("aria-label", "Tela cheia");
	full.addEventListener("click", () => (document.fullscreenElement ? document.exitFullscreen() : box.requestFullscreen?.()));
	const ctl = el("div", "ctl");
	ctl.append(play, time, full);

	const head = el("i", "playhead");
	const scrub = el("div", "scrub");
	scrub.append(bar, head);

	const total = () => (Number.isFinite(video.duration) ? video.duration : c.duration);
	const sync = () => {
		const d = total();
		time.textContent = `${fmtTime(video.currentTime)} / ${fmtTime(d)}`;
		head.style.transform = `translateX(${d > 0 ? Math.min(1, video.currentTime / d) * scrub.clientWidth : 0}px)`;
	};
	const syncIcon = () => {
		play.innerHTML = video.paused ? ICON_PLAY : ICON_PAUSE;
		play.setAttribute("aria-label", video.paused ? "Reproduzir" : "Pausar");
	};
	let raf = 0;
	const tick = () => {
		sync();
		raf = video.paused ? 0 : requestAnimationFrame(tick);
	};
	video.addEventListener("play", () => {
		syncIcon();
		if (!raf) raf = requestAnimationFrame(tick);
	});
	for (const ev of ["pause", "ended"]) video.addEventListener(ev, () => (syncIcon(), sync()));
	for (const ev of ["loadedmetadata", "timeupdate", "seeked"]) video.addEventListener(ev, sync);
	video.addEventListener("click", () => togglePlay(video));
	play.addEventListener("click", () => togglePlay(video));

	const seek = (e) => {
		const d = video.duration;
		if (!Number.isFinite(d)) return;
		const r = scrub.getBoundingClientRect();
		video.currentTime = Math.max(0, Math.min(1, (e.clientX - r.left) / r.width)) * d;
		sync();
	};
	scrub.addEventListener("pointerdown", (e) => {
		scrub.setPointerCapture(e.pointerId);
		seek(e);
	});
	scrub.addEventListener("pointermove", (e) => {
		if (scrub.hasPointerCapture(e.pointerId)) seek(e);
	});

	const label = el("div", "cutlabel mono");
	label.append(el("span", "", c.trimStart != null && c.badCount > 0 ? `corte em ${fmtTime(c.trimStart, true)}` : "sem dano"), el("span", "", fmtTime(c.duration, true)));
	syncIcon();
	sync();
	box.append(video, ctl, scrub, label);
	return box;
}

function renderDetail() {
	const host = $("#detail");
	releasePlayer();
	const c = state.clips.get(state.selected);
	if (!c || c.loading) {
		host.replaceChildren(el("p", "empty-note", "Selecione um clip para ver o detalhe."));
		return;
	}
	const s = status(c);
	const nodes = [];
	nodes.push(el("span", "name mono", c.name));
	const outPath = s === "fixed" ? c.outputs?.[0] || `${c.outDir}\\${c.name}` : null;
	if (!outPath) state.cut = false;
	const video = el("video", "player");
	video.preload = "metadata";
	video.autoplay = false;
	if (c.thumb) video.poster = c.thumb;
	const seekStart = () => {
		if (!state.cut && c.trimStart > 0 && c.badCount > 0) video.currentTime = c.trimStart;
	};
	video.src = convertFileSrc(state.cut ? outPath : c.path);
	video.addEventListener("loadedmetadata", seekStart, { once: true });
	const bar = el("div", "bar big");
	bar.style.setProperty("--lost", String((s === "corrupt" || s === "cutting" ? lostPct(c) : 0) / 100));
	bar.append(el("i", "hatch"));
	nodes.push(buildPlayer(c, video, bar));

	const seg = el("div", "seg");
	seg.setAttribute("role", "group");
	for (const [cut, text] of [[false, "Original"], [true, "Cortado"]]) {
		const b = el("button", "", text);
		b.type = "button";
		b.setAttribute("aria-pressed", String(state.cut === cut));
		b.disabled = cut && !outPath;
		b.addEventListener("click", () => {
			if (state.cut === cut) return;
			state.cut = cut;
			renderDetail();
		});
		seg.append(b);
	}
	nodes.push(seg);

	const rows = el("dl", "rows");
	const row = (k, v) => {
		const d = el("div");
		d.append(el("dt", "", k), el("dd", "mono", v));
		rows.append(d);
	};
	row("Perdido", c.lost > 0 ? `−${fmtSecs(c.lost)} s` : "0 s");
	row("Sobra", fmtTime(Math.max(0, c.duration - c.lost), true));
	row("Frames ruins", `${c.badCount} de ${c.total}`);
	row("Codec", c.codec.toUpperCase());
	nodes.push(rows);

	const cta = el("button", "btn primary cta");
	cta.type = "button";
	const lbl = el("span", "label");
	cta.append(el("i", "fill"), lbl);
	if (s === "cutting") {
		cta.classList.add("running");
		lbl.textContent = "Cortando…";
		cta.disabled = true;
		const fill = cta.querySelector(".fill");
		requestAnimationFrame(() => requestAnimationFrame(() => fill.classList.add("go")));
	} else if (s === "fixed") {
		lbl.textContent = "Abrir cortado";
		cta.addEventListener("click", () => openOutput(c));
	} else if (s === "corrupt" && cuttable(c)) {
		lbl.textContent = "Cortar trecho estragado";
		cta.addEventListener("click", () => cutOne(c.path));
	} else {
		cta.disabled = true;
		lbl.textContent = s === "corrupt" ? "Sem quadro limpo pra cortar" : s === "clean" ? "Nada pra cortar" : "Indisponível";
	}
	nodes.push(cta);
	const msg = c.scanError || c.fixError;
	if (msg) nodes.push(el("p", "note", msg));
	nodes.push(el("p", "note", "O original fica intacto. Saída em cortado\\"));
	host.replaceChildren(...nodes);
	player = video;
}

function select(path) {
	if (state.selected !== path) state.cut = false;
	state.selected = path;
	for (const [p, card] of state.cards) card.setAttribute("aria-selected", String(p === path));
	renderDetail();
}

// ---------- scanning ----------

function beginScan({ reset }) {
	if (reset) {
		state.clips.clear();
		state.cards.clear();
		state.selected = null;
		state.undo = [];
		renderDetail();
	}
	state.minId = state.maxSeen + 1;
}

function adopt(start) {
	state.maxSeen = Math.max(state.maxSeen, start.id);
	for (const path of start.paths) {
		if (!state.clips.has(path)) state.clips.set(path, { path, name: path.split(/[\\/]/).pop(), loading: true });
	}
	renderList();
}

function loadingPaths() {
	return [...state.clips.values()].filter((c) => c.loading).map((c) => c.path);
}

async function scanPaths(paths) {
	beginScan({ reset: false });
	adopt(await invoke("scan_paths", { paths: [...new Set([...loadingPaths(), ...paths])] }));
}

async function openFolder(dir, { persist = true } = {}) {
	state.folder = dir;
	beginScan({ reset: true });
	if (persist) saveSettings();
	renderChrome();
	adopt(await invoke("scan_folder", { path: dir }));
	if (state.autofix) invoke("set_autofix", { dir, enabled: true });
}

function onScanned(info) {
	if (info.scanId < state.minId) return;
	state.maxSeen = Math.max(state.maxSeen, info.scanId);
	const c = upsert(info);
	scheduleRender();
	if (state.selected === c.path) renderDetail();
}

// ---------- cutting ----------

async function cut(c) {
	c.cutting = true;
	c.fixError = null;
	updateCard(c.path);
	renderChrome();
	if (state.selected === c.path) renderDetail();
	try {
		const r = await invoke("fix_clip", { path: c.path, outDir: c.outDir });
		c.fixed = true;
		c.outputs = r.outputs;
		c.created = r.created;
		c.cutting = false;
		return { ok: true, created: r.created };
	} catch (e) {
		c.cutting = false;
		c.fixError = String(e);
		return { ok: false };
	} finally {
		c.cutting = false;
		const fill = document.querySelector(".cta .fill");
		if (fill) fill.classList.add("done");
		updateCard(c.path);
		renderChrome();
		if (state.selected === c.path) setTimeout(renderDetail, fill ? 160 : 0);
		// the card keeps its place for the shrink transition before the filter re-applies
		setTimeout(scheduleRender, 700);
	}
}

async function cutOne(path) {
	const c = state.clips.get(path);
	if (!c || !cuttable(c) || state.batch) return;
	const lost = c.lost;
	const r = await cut(c);
	if (!r.ok) return toast(`Não cortou ${c.name}. ${c.fixError}`);
	if (!r.created) return toast("Esse clip já estava corrigido.", [{ label: "Abrir pasta", fn: () => openOutput(c) }]);
	state.undo.push({ items: [{ path: c.path, outDir: c.outDir, outputs: c.outputs }] });
	toast(`Clip corrigido · ${fmtSecs(lost)} s removidos`, [
		{ label: "Abrir pasta", fn: () => openOutput(c) },
		{ label: "Desfazer", fn: undoLast },
	]);
}

async function cutAll() {
	const todo = [...state.clips.values()].filter(cuttable);
	if (state.batch || todo.length === 0) return;
	state.batch = { done: 1, total: todo.length };
	state.queue = todo.length;
	const items = [];
	let failed = 0;
	for (const c of todo) {
		renderChrome();
		const r = await cut(c);
		if (r.ok && r.created) items.push({ path: c.path, outDir: c.outDir, outputs: c.outputs });
		else if (!r.ok) failed++;
		state.batch.done = Math.min(state.batch.total, state.batch.done + 1);
		state.queue--;
	}
	state.batch = null;
	state.queue = 0;
	renderChrome();
	if (items.length) state.undo.push({ items });
	const text = `${items.length} clips corrigidos · original intacto${failed ? ` · ${failed} com erro` : ""}`;
	toast(text, items.length ? [{ label: "Desfazer", fn: undoLast }] : []);
}

async function undoLast() {
	const entry = state.undo.pop();
	if (!entry) return;
	for (const it of entry.items) {
		try {
			await invoke("undo_fix", { source: it.path, outputs: it.outputs });
		} catch (e) {
			toast(String(e));
			continue;
		}
		const c = state.clips.get(it.path);
		if (!c) continue;
		c.fixed = false;
		c.created = false;
		c.fixError = null;
		updateCard(c.path);
		if (state.selected === c.path) renderDetail();
	}
	renderChrome();
	setTimeout(scheduleRender, 400);
	toast(entry.items.length > 1 ? `${entry.items.length} cortes desfeitos` : "Corte desfeito");
}

function openOutput(c) {
	const target = c.outputs?.[0] || `${c.outDir}\\${c.name}`;
	invoke("open_path", { path: target });
}

// ---------- toast ----------

let toastTimer;
function toast(text, actions = []) {
	const t = $("#toast");
	t.replaceChildren(el("span", "", text));
	for (const a of actions) {
		t.append(el("span", "dim", "·"));
		const b = el("button", "link", a.label);
		b.type = "button";
		b.addEventListener("click", () => {
			hideToast();
			a.fn();
		});
		t.append(b);
	}
	t.dataset.state = "open";
	armToast();
}
function armToast() {
	clearTimeout(toastTimer);
	toastTimer = setTimeout(hideToast, 6000);
}
function hideToast() {
	$("#toast").dataset.state = "closed";
}

// ---------- settings, folder, files ----------

function saveSettings() {
	invoke("save_settings", { settings: { folder: state.folder, autofix: state.autofix } });
}

async function pickFolder() {
	const dir = await invoke("pick_folder");
	if (dir) openFolder(dir);
}

async function pickFiles() {
	const files = await invoke("pick_files");
	if (files.length) scanPaths(files);
}

async function toggleAutofix() {
	if (!state.folder) return toast("Escolha uma pasta para o Auto-fix vigiar.", [{ label: "Escolher pasta", fn: pickFolder }]);
	state.autofix = !state.autofix;
	await invoke("set_autofix", { dir: state.folder, enabled: state.autofix });
	saveSettings();
	renderChrome();
}

async function handleDrop(paths) {
	// A single dropped folder becomes the library; anything else is added to it.
	if (paths.length === 1 && !/\.[A-Za-z0-9]{2,4}$/.test(paths[0])) return openFolder(paths[0]);
	scanPaths(paths);
}

// ---------- keyboard ----------

function columns() {
	const grid = document.querySelector(".grid");
	return grid ? getComputedStyle(grid).gridTemplateColumns.split(" ").length : 1;
}

document.addEventListener("keydown", (e) => {
	if (state.view !== "library") return;
	const onButton = e.target instanceof HTMLButtonElement;
	if (e.key === " " && !onButton && player) {
		e.preventDefault();
		togglePlay(player);
		return;
	}
	if ((e.key === "j" || e.key === "l") && !(e.ctrlKey || e.metaKey || e.altKey) && player && Number.isFinite(player.duration)) {
		player.currentTime = Math.max(0, Math.min(player.duration, player.currentTime + (e.key === "j" ? -5 : 5)));
		return;
	}
	if (e.key === "Enter" && !onButton && state.selected) {
		e.preventDefault();
		cutOne(state.selected);
	} else if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "z") {
		e.preventDefault();
		undoLast();
	} else if (e.key.startsWith("Arrow") && order.length) {
		e.preventDefault();
		const step = { ArrowLeft: -1, ArrowRight: 1, ArrowUp: -columns(), ArrowDown: columns() }[e.key];
		const i = order.indexOf(state.selected);
		const next = i < 0 ? 0 : Math.max(0, Math.min(order.length - 1, i + step));
		select(order[next]);
		state.cards.get(order[next])?.focus({ preventScroll: false });
	}
});

// ---------- wiring ----------

$("#nav-library").addEventListener("click", () => ((state.view = "library"), renderChrome()));
$("#nav-settings").addEventListener("click", () => ((state.view = "settings"), renderChrome()));
$("#nav-autofix").addEventListener("click", toggleAutofix);
$("#nav-exported").addEventListener("click", () => {
	if (state.folder) invoke("open_path", { path: `${state.folder}\\cortado` });
	else toast("Escolha uma pasta primeiro.");
});
$("#toast").addEventListener("pointerenter", () => clearTimeout(toastTimer));
$("#toast").addEventListener("pointerleave", () => {
	if ($("#toast").dataset.state === "open") armToast();
});
$("#btn-folder").addEventListener("click", pickFolder);
$("#btn-add").addEventListener("click", pickFiles);
$("#btn-all").addEventListener("click", cutAll);
$("#btn-clear").addEventListener("click", () => setFilter("all"));
$("#empty-pick").addEventListener("click", pickFolder);
$("#empty-add").addEventListener("click", pickFiles);
$("#banner-link").addEventListener("click", () => invoke("open_path", { path: FFMPEG_URL }));
for (const tab of document.querySelectorAll(".tab")) tab.addEventListener("click", () => setFilter(tab.dataset.filter));

listen("clip-scanned", (e) => onScanned(e.payload));
listen("autofix-done", (e) => {
	state.flash.add(e.payload);
	scanPaths([e.payload]);
	setTimeout(() => state.flash.delete(e.payload), 1500);
});
listen("tauri://drag-enter", () => ($("#overlay").hidden = false));
listen("tauri://drag-leave", () => ($("#overlay").hidden = true));
listen("tauri://drag-drop", (e) => {
	$("#overlay").hidden = true;
	if (e.payload.paths?.length) handleDrop(e.payload.paths);
});

async function boot() {
	renderDetail();
	renderChrome();
	invoke("check_ffmpeg").then((ok) => {
		state.ffmpeg = ok;
		$("#banner").hidden = ok;
	});
	const s = await invoke("load_settings");
	state.autofix = !!s.autofix;
	if (s.folder) await openFolder(s.folder, { persist: false });
	renderChrome();
}
boot();
