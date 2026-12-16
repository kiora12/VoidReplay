/* WebView2 bridge. The native recorder owns state, files, hotkeys and devices. */
(() => {
  'use strict';
  const $ = id => document.getElementById(id);
  const all = selector => [...document.querySelectorAll(selector)];
  const svgNS = 'http://www.w3.org/2000/svg';
  function el(tag, name, text) {
    const node = document.createElement(tag);
    if (name) node.className = name;
    if (text !== undefined) node.textContent = text;
    return node;
  }
  function put(node, value) {
    const text = String(value ?? '');
    if (node.textContent !== text) node.textContent = text;
  }
  function label(button, str) {
    button.setAttribute('aria-label', str);
    button.title = str;
  }
  function send(cmd, fields = {}) {
    window.ipc?.postMessage(JSON.stringify({cmd, ...fields}));
  }
  let state, prefs, current = 'home', lastMessage = '', lastMessageId, toastTimer;
  function toast(message) {
    if (!message) return;
    clearTimeout(toastTimer);
    const target = document.querySelector('dialog[open]') || document.body;
    if ($('toast').parentNode !== target) target.append($('toast'));
    put($('toast'), message);
    $('toast').hidden = false;
    toastTimer = setTimeout(() => { $('toast').hidden = true; }, 5200);
  }
  function seconds(time, hours = false) {
    const n = Math.max(0, Math.floor(Number(time) || 0));
    const pad = x => String(x).padStart(2, '0');
    return (hours || n >= 3600 ? pad(Math.floor(n / 3600)) + ':' : '') +
      pad(Math.floor(n / 60) % 60) + ':' + pad(n % 60);
  }
  function size(bytes) {
    const mb = bytes / 1048576;
    if (mb < 1) return Math.ceil(bytes / 1024) + ' КБ';
    return mb < 1024 ? mb.toFixed(1) + ' МБ' : (mb / 1024).toFixed(2) + ' ГБ';
  }
  const glyphs = {
    widgets:'M3 3h7v7H3zM14 3h7v7h-7zM3 14h7v7H3zM14 14h7v7h-7z',
    settings:'M9 4l1-2h4l1 2 2 1 2.5.1 2 3.5L20 11v2l1.5 2.4-2 3.5L17 19l-2 1-1 2h-4l-1-2-2-1-2.5-.1-2-3.5L4 13v-2L2.5 8.6l2-3.5L7 5zM8.5 12a3.5 3.5 0 1 0 7 0 3.5 3.5 0 1 0-7 0',
    grip:'M6 9h.2M12 9h.2M18 9h.2M6 15h.2M12 15h.2M18 15h.2',
    screen:'M4 4h16q1 0 1 1v11H3V5q0-1 1-1zM8 20h8M12 16v4',
    window:'M3 4H21V20H3ZM3 9H21M6 6.5h.3M9 6.5h.3',
    gallery:'M3 4H21V20H3ZM3 8h18M3 16h18M10 4v4M15 4v4M10 16v4M15 16v4',
    tune:'M3 7h3m5 0h10M3 17h10m5 0h3M6 7a2.5 2.5 0 1 0 5 0 2.5 2.5 0 1 0-5 0M13 17a2.5 2.5 0 1 0 5 0 2.5 2.5 0 1 0-5 0',
    wave:'M3 10v4M7.5 6v12M12 3v18M16.5 8v8M21 10v4',
    keyboard:'M2 5h20v14H2zM5 9h.4M9 9h.4M13 9h.4M17 9h.4M5 12h.4M9 12h.4M13 12h.4M17 12h.4M8 15h8',
    palette:'M12 3a9 9 0 1 0 0 18c3 0-1-5 2-5h2a5 5 0 0 0 5-5c0-5-5-8-9-8zM7 10h.3M10 7h.3M15 7h.3M17.5 10.5h.3',
    folder:'M2 6q0-1 1-1h6l2 2h10q1 0 1 1v10q0 1-1 1H3q-1 0-1-1zM2 10h20',
    tray:'M3 13v6h18v-6M12 3v12M7 10l5 5 5-5',
    exit:'M10 4H4v16h6M9 12h12m-5-5 5 5-5 5',
    down:'M6 9l6 6 6-6', right:'M9 6l6 6-6 6', up:'M6 15l6-6 6 6',
    refresh:'M3 11a9 9 0 0 1 15-5l2 2m0-5v5h-5M21 13a9 9 0 0 1-15 5l-2-2m0 5v-5h5',
    replay:'M3 4v6h6M3 10a9 9 0 1 1 2 8M12 7v5l3 2',
    record:'M3 12a9 9 0 1 1 18 0 9 9 0 1 1-18 0M9 12a3 3 0 1 0 6 0 3 3 0 1 0-6 0',
    power:'M12 3v8M7 6a8 8 0 1 0 10 0',
    play:'M6 4l13 8-13 8z', stop:'M5 5h14v14H5z', pause:'M8 5v14M16 5v14',
    flag:'M5 21V4c6-3 8 3 15 0v10c-7 3-9-3-15 0',
    close:'M6 6l12 12M18 6 6 18',
    mic:'M9 6a3 3 0 0 1 6 0v6a3 3 0 0 1-6 0zM5 11v1a7 7 0 0 0 14 0v-1M12 19v3',
    chat:'M3 5q0-1 1-1h16q1 0 1 1v11q0 1-1 1h-9l-6 4v-4H4q-1 0-1-1ZM7 9h10M7 13h6'
  };
  function draw(node, name) {
    if (node.firstChild && node.dataset.icon === name) return;
    node.dataset.icon = name;
    node.setAttribute('aria-hidden', 'true');
    const svg = document.createElementNS(svgNS,'svg');
    const path = document.createElementNS(svgNS,'path');
    svg.setAttribute('viewBox','0 0 24 24');
    path.setAttribute('d', glyphs[name]);
    path.setAttribute('fill','none');
    path.setAttribute('stroke','currentColor');
    path.setAttribute('stroke-width','1.75');
    path.setAttribute('stroke-linecap','round');
    path.setAttribute('stroke-linejoin','round');
    svg.append(path);
    node.replaceChildren(svg);
  }
  function icon(name) {
    const node = el('i');
    draw(node, name);
    return node;
  }
  all('[data-icon]').forEach(node => draw(node,node.dataset.icon));
  // Static line art. The separate segmented bar reflects real buffered time.
  for (let i = 0; i < 50; i++) {
    const t = i / 49, path = document.createElementNS(svgNS, 'path');
    const coords = [
      'M -10',84 + t * 95,'C 120',43 + t * 126,160,169 - t * 152,292,112 - t * 35,
      'S 388',-49 + t * 199,478,30 + t * 112
    ];
    path.setAttribute('d', coords.join(' '));
    path.setAttribute('stroke','currentColor');
    path.setAttribute('stroke-width','1.2');
    path.setAttribute('stroke-opacity', String(.18 + .6 * Math.pow(1-t,2)));
    path.setAttribute('fill','none');
    $('ribbon').append(path);
  }

  const nav = all('[data-nav]');
  function navigate(id) {
    current = id;
    for (const button of nav) {
      const match = button.dataset.nav === id;
      $(button.dataset.nav).hidden = !match;
      if (match) {
        button.setAttribute('aria-current','page');
        put($('heading'), [...button.childNodes].find(n => n.nodeType === Node.TEXT_NODE)?.textContent);
      } else button.removeAttribute('aria-current');
    }
    if (!state?.overlay && (id === 'gallery' || id === 'audio')) send('refresh');
    if (state) render(true);
    document.querySelector('main').scrollTo(0,0);
    $('heading').focus({preventScroll:true});
  }
  nav.forEach(button => button.onclick = () => navigate(button.dataset.nav));
  all('[data-go]').forEach(button => button.onclick = () => navigate(button.dataset.go));
  all('[data-cmd]').forEach(button => button.onclick = () => {
    const cmd = button.dataset.cmd;
    if (cmd === 'hide') button.closest('dialog')?.close();
    if ((cmd === 'replay' || cmd === 'record') && !state?.active &&
        !state?.sources?.some(s => s.id === prefs.source)) {
      $('source').focus();
      try { $('source').showPicker(); }
      catch { toast('Сначала выберите окно игры или монитор.'); }
      return;
    }
    send(cmd);
  });
  all('[data-close]').forEach(button => button.onclick = () => button.closest('dialog').close());
  $('exit').onclick = () => state?.active ? $('confirm').showModal() : send('quit');

  const defaultOrder = ['replay','clip','long','record','pause','mark'];
  const actionNames = {
    replay:'Включить повтор', clip:'Сохранить момент', long:'Длинный повтор',
    record:'Начать или завершить запись', pause:'Пауза и продолжение', mark:'Добавить метку', panel:'Открыть или скрыть оверлей'
  };
  const keyActions = ['clip','long','record','pause','mark','panel'];
  const buttonFor = name => document.querySelector('button[data-cmd="' + name + '"]');
  const modeFields = ['source','audio','mic','chat','separate','volumes','bitrates','width','height','fps','mbps','before','long','after','dir'];
  const isMonitor = id => id?.startsWith('m:') || state.sources?.some(x => x.id === id && x.monitor);
  function save(changes) {
    if (!prefs) return;
    prefs = {...prefs, ...changes};
    send('settings', {settings:prefs});
    render(true);
  }
  const recommended = {
    width:1920,height:1080,fps:60,mbps:20,fastNvenc:false,bitrates:[320,128,192],before:30,long:90,after:5
  };
  const speedButtons = all('[data-fps]');
  function videoMode(fps) {
    if (!prefs || (prefs.height === 1080 && prefs.fps === fps && !prefs.fastNvenc)) return;
    const mbps = fps === 60 && prefs.fastNvenc && prefs.mbps === 25 ? 20 : prefs.mbps;
    save({width:1920,height:1080,fps,mbps,fastNvenc:false});
  }
  $('light60').onclick = () => save({width:1920,height:1080,fps:60,mbps:25,fastNvenc:true});
  for (const button of speedButtons) button.onclick = () => videoMode(Number(button.dataset.fps));
  const alternateRate = () => prefs.height === 1080 && prefs.fps === 30 ? 60 : 30;
  $('switch-rate').onclick = () => videoMode(alternateRate());
  $('apply-profile').onclick = () => {
    save(recommended);
    toast(state?.active ? 'Профиль подготовлен для следующего захвата.' : 'Профиль 1080p60 применён.');
  };
  const audioProfiles = all('[data-rates]');
  for (const button of audioProfiles) button.onclick = () => {
    save({bitrates:button.dataset.rates.split(',').map(Number)});
  };
  // Decimal GB, nominal bitrate of all encoded streams, no container overhead.
  function bytesPerHour(s) {
    const [mix,mic,chat] = s.bitrates;
    const extras = s.separate ? mix + (s.mic ? mic : 0) + (s.chat ? chat : 0) : 0;
    return (s.mbps * 1000 + (s.audio === 'off' ? 0 : mix + extras)) * 450000;
  }
  function gb(n) { return (n/1e9).toFixed(1).replace('.',','); }
  function space(node,s,free) {
    const perHour = bytesPerHour(s);
    const known = Number.isFinite(free) && free >= 0;
    const minutes = known ? Math.floor(free * 60 / perHour) : 0;
    let text = 'Около ' + gb(perHour) + ' ГБ/ч';
    if (known) {
      const time = minutes < 1 ? 'менее минуты' :
        (minutes >= 60 ? Math.floor(minutes/60) + ' ч ' : '') + (minutes%60) + ' мин';
      text += ' · Свободно ' + gb(free) + ' ГБ · Осталось примерно ' + time;
    }
    node.dataset.low = String(known && minutes < 10);
    node.hidden = !known && node.id === 'space-home';
    put(node,text);
  }
  const monitorChoice = $('monitor-choice');
  function chooseMonitor(audio) {
    const source = monitorChoice.dataset.source;
    monitorChoice.close();
    save({source, audio, auto:false, chat:0, mic:audio === 'off' ? '' : prefs.mic});
  }
  $('monitor-system').onclick = () => chooseMonitor('system');
  $('monitor-silent').onclick = () => chooseMonitor('off');
  function changePref(node) {
    if (!prefs) return;
    const key = node.dataset.pref;
    const value = node.type === 'checkbox' ? node.checked :
      typeof prefs[key] === 'number' ? Number(node.value) : node.value;
    const changes = {[key]:value};
    if (key === 'source') {
      if (isMonitor(value) && value !== prefs.source) {
        node.value = prefs.source;
        monitorChoice.dataset.source = value;
        $('monitor-mic').hidden = !prefs.mic;
        monitorChoice.showModal();
        return;
      }
      if (value !== prefs.source) {
        changes.auto = false;
        if (prefs.auto) toast('После смены окна автозапись нужно включить заново.');
      }
      const source = state.sources.find(x => x.id === value);
      if (isMonitor(prefs.source) && !isMonitor(value) && prefs.audio === 'system') {
        changes.audio = 'game';
        toast(state.active ? 'Со следующего захвата вместо общего звука Windows будет записываться звук игры.' :
          'Выбран звук игры. Общий звук Windows отключён.');
      }
      if (source && source.pid === prefs.chat) changes.chat = 0;
    }
    if (key === 'audio' && value === 'off') {
      changes.mic = '';
      changes.chat = 0;
      if (prefs.mic || prefs.chat) toast(state.active ?
        'Микрофон и чат выключатся после остановки захвата.' : 'Микрофон и чат тоже выключены.');
    }
    if (key === 'audio' && value === 'system' && prefs.chat) {
      changes.chat = 0;
      toast('Отключили отдельный чат, чтобы не записывать его дважды.');
    }
    save(changes);
  }
  $('resolution').onchange = e => {
    const height = Number(e.target.value);
    save({height, width:height === 720 ? 1280 : 1920});
  };
  function setValue(input, value) {
    if (input.type === 'checkbox') {
      if (input.checked !== Boolean(value)) input.checked = Boolean(value);
    } else if (input.value !== String(value) && input.dataset.sliding !== 'yes') {
      input.value = String(value);
    }
    if (input.type === 'range') paintSlider(input);
  }
  function paintSlider(input) {
    const ratio = (input.valueAsNumber - Number(input.min)) / (Number(input.max) - Number(input.min));
    input.style.setProperty('--value', (100 * ratio) + '%');
    const unit = input.id === 'mbps' ? ' Мбит/с' : input.id.startsWith('volume') ? '%' : ' с';
    const text = input.value + unit;
    put(input.nextElementSibling, text);
    input.setAttribute('aria-valuetext',text);
  }
  function sliderEvents(input) {
    input.addEventListener('input', () => {
      input.dataset.sliding = 'yes';
      paintSlider(input);
    });
    input.addEventListener('change', () => delete input.dataset.sliding);
    input.addEventListener('blur', () => delete input.dataset.sliding);
  }
  function options(select, choices, currentValue) {
    const groups = new Map(), list = [];
    for (const [value,name,group] of choices) {
      const opt = new Option(name, String(value));
      if (!group) list.push(opt);
      else {
        if (!groups.has(group)) {
          const container = el('optgroup');
          container.label = group;
          groups.set(group, container);
          list.push(container);
        }
        groups.get(group).append(opt);
      }
    }
    select.replaceChildren(...list);
    select.value = String(currentValue);
  }
  function devices() {
    const src = state.sources || [], mics = state.mics || [];
    const currentSource = src.find(item => item.id === prefs.source);
    const windows = [['','Выберите окно игры']];
    if (!currentSource && prefs.source) {
      windows.push([prefs.source,prefs.auto && prefs.autoExe ? 'Ожидание ' + prefs.autoExe : 'Источник недоступен']);
    }
    src.forEach(item => windows.push([item.id,item.name,item.monitor || item.id.startsWith('m:') ? 'Мониторы' : 'Окна']));
    options($('source'), windows, prefs.source);
    const micList = [['','Выключен'], ...mics.map(item => [item.id,item.name])];
    if (prefs.mic && !mics.some(item => item.id === prefs.mic)) micList.push([prefs.mic,'Устройство недоступно']);
    options($('mic'),micList,prefs.mic);
    const seen = new Set([0, currentSource?.pid]), chatList = [[0,'Выключен']];
    for (const item of src) {
      if (!item.pid || seen.has(item.pid) || item.monitor) continue;
      seen.add(item.pid);
      chatList.push([item.pid,item.name + ' · ' + item.pid]);
    }
    if (!chatList.some(([pid]) => pid === prefs.chat)) chatList.push([prefs.chat,'Процесс недоступен']);
    options($('chat'),chatList,prefs.chat);
    options($('mix-source'),[['game','Звук игры'],['system','Весь звук Windows'],['off','Без звука']],prefs.audio);
    $('mix-source').options[0].disabled = isMonitor(prefs.source);
    $('mic').disabled = $('separate').disabled = prefs.audio === 'off';
    $('chat').disabled = prefs.audio !== 'game';
    const available = !!currentSource && !isMonitor(prefs.source);
    $('auto').disabled = !prefs.auto && !available;
    const targetName = currentSource?.exe || prefs.autoExe || currentSource?.name;
    put($('auto-hint'),available || prefs.auto ?
      'Начинать запись видео при запуске ' + (targetName || 'выбранной игры') + ', пока VOID открыт.' :
      'Сначала выберите окно игры в разделе «Захват».');
  }
  const channels = [
    ['audio','Звук игры или системы','wave'],
    ['mic','Микрофон','mic'],
    ['chat','Голосовой чат','chat']
  ];
  channels.forEach(([key,name,glyph],i) => {
    const track = el('div','track');
    const row = el('div','row'), sourceLabel = el('label'), select = el('select');
    sourceLabel.htmlFor = key === 'audio' ? 'mix-source' : key;
    sourceLabel.append(icon(glyph),name);
    select.id = sourceLabel.htmlFor;
    select.dataset.pref = key;
    row.append(sourceLabel,select);
    const channel = el('div','channel'), slider = el('div','slider');
    const level = el('div','level'), volume = el('input'), output = el('output'), rate = el('select');
    volume.id = 'volume'+i;
    volume.type = 'range'; volume.min = '0'; volume.max = '150';
    volume.setAttribute('aria-label', name + ', громкость');
    output.setAttribute('for', volume.id);
    sliderEvents(volume);
    volume.onchange = () => {
      const volumes = prefs.volumes.slice();
      volumes[i] = volume.valueAsNumber;
      save({volumes});
    };
    level.id = 'peak'+i;
    level.setAttribute('aria-hidden','true');
    level.append(el('span'));
    rate.id = 'rate'+i;
    rate.setAttribute('aria-label', name + ', битрейт');
    for (const n of [64,96,128,160,192,224,256,320]) rate.add(new Option(n + ' кбит/с',String(n)));
    rate.onchange = () => {
      const bitrates = prefs.bitrates.slice();
      bitrates[i] = Number(rate.value);
      save({bitrates});
    };
    slider.append(volume,output);
    channel.append(slider,rate);
    track.append(row,channel,level);
    $('mixer').append(track);
  });
  function mixer() {
    for (const button of audioProfiles) {
      const values = button.dataset.rates.split(',');
      const count = prefs.separate ? 3 : 1;
      put(button,values.slice(0,count).join(' / ') + (prefs.separate ? '' : ' кбит/с'));
      button.setAttribute('aria-pressed',String(values.slice(0,count).every((v,i) => +v === prefs.bitrates[i])));
    }
    put($('rates-label'),prefs.separate ? 'Микс и игра / микрофон / чат, кбит/с' : 'Битрейт общего микса AAC');
    $('mic-note').hidden = !prefs.separate || prefs.audio === 'off';
    put($('mix-hint'),prefs.audio === 'off' ? 'Режим без звука. Чтобы добавить звук, выберите источник в микшере.' : prefs.separate ?
      'Сохраняются общий стереомикс и дорожки включённых источников.' :
      'Все включённые источники сводятся в одну стереодорожку.');
    put($('mix-note'),prefs.audio === 'off' ? '' : prefs.audio === 'system' ?
      'Общий звук Windows уже включает голосовой чат.' :
      'Для чата выберите отдельное окно приложения. Его звук добавится в общий микс.');
    channels.forEach(([key,name],i) => {
      const enabled = prefs.audio !== 'off' && (i === 0 || !!prefs[key]);
      const vol = $('volume'+i), rate = $('rate'+i);
      vol.disabled = !enabled;
      rate.hidden = i !== 0 && !prefs.separate;
      rate.disabled = !enabled || (i !== 0 && !prefs.separate);
      rate.title = i === 0 ? (prefs.separate ? 'Битрейт общего микса и дорожки игры' : 'Битрейт общего микса') :
        prefs.separate ? 'Битрейт отдельной дорожки' : 'Доступно для раздельных дорожек';
      rate.setAttribute('aria-label',i === 0 ? rate.title : name + ', битрейт');
      if (![...rate.options].some(opt => Number(opt.value) === prefs.bitrates[i]))
        rate.add(new Option(prefs.bitrates[i] + ' кбит/с',String(prefs.bitrates[i])));
      setValue(rate,prefs.bitrates[i]);
      setValue(vol,prefs.volumes[i]);
    });
  }
  const settingsControls = all('[data-pref]');
  for (const input of settingsControls) {
    if (input.type === 'range') sliderEvents(input);
    input.addEventListener('change', () => changePref(input));
  }

  const themes = {void:'Void Dark', glass:'Liquid Glass', oled:'OLED', minimal:'Minimal'};
  const accents = {violet:['Сиреневый','#b4a0ff'],blue:['Голубой','#8ecbff'],mint:['Мятный','#73dfc1'],orange:['Персиковый','#ffb17c']};
  for (const [id,name] of Object.entries(themes)) {
    const button = el('button');
    button.append(el('span','sample '+id),name);
    button.dataset.theme = id;
    button.onclick = () => save({theme:id});
    $('themes').append(button);
  }
  for (const [id,[name,color]] of Object.entries(accents)) {
    const button = el('button');
    button.style.setProperty('--swatch',color);
    label(button,name);
    button.dataset.accent = id;
    button.onclick = () => save({accent:id});
    $('accents').append(button);
  }
  function appearance() {
    document.body.dataset.theme = prefs.theme || 'void';
    document.body.dataset.layout = prefs.layout || 'compact';
    document.body.dataset.position = prefs.position || 'left';
    document.body.style.setProperty('--accent',(accents[prefs.accent] || accents.violet)[1]);
    all('#themes button').forEach(button => button.setAttribute('aria-pressed',String(button.dataset.theme === prefs.theme)));
    all('#accents button').forEach(button => button.setAttribute('aria-pressed',String(button.dataset.accent === prefs.accent)));
    const record = prefs.primary === 'record';
    const first = record ? $('continuous') : $('instant');
    if ($('modes').firstElementChild !== first) $('modes').prepend(first);
    const order = [...new Set([...(prefs.order || []),...defaultOrder])].filter(name => defaultOrder.includes(name));
    const signature = order.join(',');
    if ($('sort-actions').dataset.order === signature) return;
    $('sort-actions').dataset.order = signature;
    $('sort-actions').replaceChildren();
    for (const [group,heading,keys] of [
      ['replay-buttons','Кнопки повтора',defaultOrder.slice(0,3)],
      ['record-buttons','Кнопки записи',defaultOrder.slice(3)]
    ]) {
      const arranged = order.filter(name => keys.includes(name));
      $('sort-actions').append(el('h3','',heading));
      arranged.forEach((name, at) => {
        $(group).append(buttonFor(name));
        const row = el('div','row');
        row.append(el('span','',actionNames[name]));
        for (const delta of [-1,1]) {
          const button = el('button','icon');
          const other = arranged[at+delta];
          button.disabled = !other;
          button.dataset.sort = name + delta;
          button.append(icon(delta < 0 ? 'up' : 'down'));
          label(button,actionNames[name] + (delta < 0 ? ' — переместить выше' : ' — переместить ниже'));
          button.onclick = () => {
            const moved = order.slice();
            const i = order.indexOf(name), j = order.indexOf(other);
            [moved[i],moved[j]] = [other,name];
            save({order:moved});
            const again = document.querySelector('[data-sort="'+name+delta+'"]');
            (again.disabled ? document.querySelector('[data-sort="'+name+(-delta)+'"]') : again).focus();
          };
          row.append(button);
        }
        $('sort-actions').append(row);
      });
    }
  }

  // While the binding dialog is open, the host suspends global registration.
  const keyDialog = $('key-dialog');
  let actionIndex = -1, listening = false;
  const keyAliases = {
    PageDown:'PgDn',PageUp:'PgUp',ArrowUp:'Up',ArrowDown:'Down',ArrowLeft:'Left',ArrowRight:'Right'
  };
  const supported = [
    'PgDn','PgUp','Home','End','Insert','Delete','Space','Backspace','Up','Down','Left','Right','Pause',
    ...Array.from({length:24},(_,i) => 'F'+(i+1)).filter(x => x !== 'F12'),
    ...'ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789'
  ];
  for (const key of supported) $('key-name').add(new Option(key,key));
  const modifiers = all('[data-mod]');
  function combination() {
    return [...modifiers.filter(b => b.getAttribute('aria-pressed') === 'true').map(b => b.dataset.mod),$('key-name').value].join('+');
  }
  function chooseKey(parts) {
    for (const button of modifiers) button.setAttribute('aria-pressed',String(parts.includes(button.dataset.mod)));
    $('key-name').value = parts.at(-1);
  }
  function validateKey() {
    const combo = combination();
    const duplicate = prefs.keys.findIndex((key,i) => i !== actionIndex && key === combo);
    $('save-key').disabled = duplicate !== -1 || !$('key-name').value;
    put($('key-error'),duplicate !== -1 ? 'Уже назначено для действия «' + actionNames[keyActions[duplicate]] + '».' : '');
    put($('listen').lastElementChild, listening ? 'Нажмите новое сочетание' : combo + ' · Записать заново');
  }
  function openKey(i) {
    if (!prefs) return;
    actionIndex = i;
    chooseKey(prefs.keys[i].split('+'));
    send('editing', {value:true});
    put($('key-heading'),actionNames[keyActions[i]]);
    listening = true;
    validateKey();
    keyDialog.showModal();
    $('listen').focus();
  }
  function stopListening() {
    if (!keyDialog.open) return;
    listening = false;
    validateKey();
  }
  $('listen').onclick = () => { listening = true; validateKey(); };
  $('listen').onblur = stopListening;
  modifiers.forEach(button => button.onclick = () => {
    button.setAttribute('aria-pressed',String(button.getAttribute('aria-pressed') !== 'true'));
    stopListening();
  });
  $('key-name').onchange = stopListening;
  keyDialog.addEventListener('keydown', event => {
    if (!listening || event.code === 'Escape' || event.code === 'Tab') return;
    event.preventDefault();
    if (event.repeat || /^(Control|Shift|Alt)(Left|Right)$/.test(event.code)) return;
    const key = keyAliases[event.code] || event.code.replace(/^(Key|Digit)/,'');
    if (event.metaKey || !supported.includes(key)) {
      put($('key-error'),'Эта клавиша недоступна. Выберите другую из списка.');
      return;
    }
    const parts = [];
    if (event.ctrlKey) parts.push('Ctrl');
    if (event.altKey) parts.push('Alt');
    if (event.shiftKey) parts.push('Shift');
    chooseKey([...parts,key]);
    stopListening();
  });
  $('save-key').onclick = () => {
    const keys = prefs.keys.slice();
    keys[actionIndex] = combination();
    save({keys});
    keyDialog.close();
  };
  keyDialog.onclose = () => {
    listening = false;
    actionIndex = -1;
    send('editing',{value:false});
  };
  keyActions.forEach((name,i) => {
    const button = el('button'), row = el('div','row');
    button.id = 'key'+i;
    button.onclick = () => openKey(i);
    row.append(el('span','',actionNames[name]),button);
    $('bindings').append(row);
  });
  function bindings() {
    prefs.keys.forEach((key,i) => {
      const button = $('key'+i);
      if (!button || button.dataset.combo === key) return;
      button.dataset.combo = key;
      button.replaceChildren(...key.split('+').map(part => el('kbd','',part)));
      label(button,actionNames[keyActions[i]] + ' · ' + key + ' · Изменить');
      const action = buttonFor(keyActions[i]);
      if (action?.querySelector('kbd')) put(action.querySelector('kbd'),key);
    });
  }

  // Only the opened clip is decoded. File and window names are treated as plain text.
  const player = $('player'), video = $('video');
  let selected, librarySignature = '';
  const previews = new Map();
  // Reuse a frame already decoded for the viewer. Never launch background
  // decoders to scan a folder or to reopen a file that failed to play.
  function rememberPreview() {
    if (!selected || !video.videoWidth || !video.videoHeight || video.seeking || previews.has(selected.id)) return;
    const canvas = el('canvas');
    canvas.width = 192;
    canvas.height = 108;
    canvas.setAttribute('aria-hidden','true');
    const ctx = canvas.getContext('2d');
    if (!ctx) return;
    const scale = Math.min(canvas.width/video.videoWidth,canvas.height/video.videoHeight);
    const w = video.videoWidth*scale, h = video.videoHeight*scale;
    ctx.drawImage(video,(canvas.width-w)/2,(canvas.height-h)/2,w,h);
    previews.set(selected.id,canvas);
    if (previews.size > 24) previews.delete(previews.keys().next().value);
    const item = all('#clips .clip').find(b => b.dataset.id === selected.id);
    item?.querySelector('.preview').append(canvas);
  }
  video.addEventListener('loadeddata',rememberPreview);
  video.addEventListener('seeked',rememberPreview);
  const readableDay = new Intl.DateTimeFormat('ru-RU',{year:'numeric',month:'long',day:'numeric'});
  const readableTime = new Intl.DateTimeFormat('ru-RU',{hour:'2-digit',minute:'2-digit'});
  function dateText(text,fmt) {
    const date = new Date(text);
    return Number.isNaN(date.getTime()) ? '' : fmt.format(date);
  }
  function clipMarks(clip) {
    return Array.isArray(clip.marks) ? clip.marks.filter(t => Number.isFinite(t) && t >= 0) : [];
  }
  function seek(target) {
    video.currentTime = Math.max(0,Math.min(Number(target), video.duration || Infinity));
  }
  function playerFailed() {
    if (!player.open || !selected) return;
    $('video-error').hidden = false;
    $('at-start').disabled = $('at-end').disabled = true;
  }
  function openClip(clip) {
    selected = clip;
    const marks = clipMarks(clip);
    put($('clip-name'),clip.name);
    $('clip-name').title = clip.name;
    $('video-error').hidden = true;
    $('marks').replaceChildren();
    for (const t of marks) {
      const b = el('button');
      b.append(icon('flag'),seconds(t));
      b.onclick = () => seek(t);
      $('marks').append(b);
    }
    $('trim').open = false;
    $('start').value = '0';
    $('end').value = String(clip.duration || 0);
    $('at-start').disabled = $('at-end').disabled = true;
    player.showModal();
    if (!clip.url) { playerFailed(); return; }
    video.onloadedmetadata = () => {
      if (!selected) return;
      $('at-start').disabled = $('at-end').disabled = false;
      if (Number.isFinite(video.duration)) $('end').value = String(video.duration);
      if (marks.length) seek(marks[0] - 3);
    };
    video.onerror = playerFailed;
    video.src = clip.url;
    video.load();
  }
  player.onclose = () => {
    selected = null;
    video.pause();
    video.onerror = null;
    video.onloadedmetadata = null;
    video.removeAttribute('src');
    video.load();
  };
  $('play').onclick = () => { video.pause(); send('play',{id:selected.id}); };
  $('show').onclick = () => send('show',{id:selected.id});
  for (const name of ['start','end']) $('at-'+name).onclick = () => {
    $(name).value = String(Number(video.currentTime.toFixed(3)));
  };
  $('trim-copy').onclick = () => {
    const start = $('start').valueAsNumber, end = $('end').valueAsNumber;
    const duration = Number.isFinite(video.duration) ? video.duration : selected.duration;
    if (!(start >= 0 && end > start && end <= duration + .01)) {
      toast('Выберите начало и конец внутри записи. Конец должен быть позже начала.');
      return;
    }
    send('trim',{id:selected.id,start,end});
    player.close();
  };
  function library() {
    const query = $('search').value.toLocaleLowerCase().trim();
    const clips = state.clips || [];
    const key = JSON.stringify([clips,query,state.recoverable]);
    if (librarySignature === key) return;
    librarySignature = key;
    $('recover').hidden = !state.recoverable;
    put($('recover-text'),'Незавершённых записей — ' + state.recoverable);
    const visible = clips.filter(clip => !query ||
      [clip.game,clip.name,clip.date,dateText(clip.date,readableDay)].join(' ').toLocaleLowerCase().includes(query));
    const content = document.createDocumentFragment();
    if (!visible.length) {
      const empty = el('div','empty');
      empty.append(icon('gallery'),el('h2','',query ? 'Ничего не найдено' : 'Записей пока нет'));
      empty.append(el('span','',query ? 'Измените поисковый запрос.' : 'Здесь появятся сохранённые моменты и видео.'));
      const back = el('button','',query ? 'Очистить поиск' : 'Перейти к захвату');
      back.onclick = () => {
        if (!query) navigate('home');
        else { $('search').value = ''; library(); $('search').focus(); }
      };
      empty.append(back);
      content.append(empty);
    }
    let previousDay = '';
    for (const clip of visible) {
      const b = el('button','card clip'), details = el('span','details'), preview = el('span','preview');
      const day = dateText(clip.date,readableDay) || 'Без даты';
      if (day !== previousDay) {
        content.append(el('h2','day',day));
        previousDay = day;
      }
      const marks = clipMarks(clip);
      const info = [dateText(clip.date,readableTime),size(clip.size),marks.length ? 'Меток ' + marks.length : ''].filter(Boolean).join(' · ');
      const category = clip.name.includes('_Session_') ? 'Запись' : clip.name.includes('_Clip_') ?
        'Момент' : clip.name.includes('_Copy_') ? 'Копия' : 'Видео';
      const name = typeof clip.game === 'string' && clip.game ? clip.game.replace(/\.exe$/i,'') + ' · ' + category : clip.name;
      details.append(el('span','',name),el('span','hint',info));
      preview.append(icon('play'));
      if (previews.has(clip.id)) preview.append(previews.get(clip.id));
      b.dataset.id = clip.id;
      b.append(preview, details, el('time','',clip.duration > 0 ? seconds(clip.duration) : '—'), icon('right'));
      b.title = clip.name;
      b.onclick = () => openClip(clip);
      content.append(b);
    }
    $('clips').replaceChildren(content);
  }
  $('search').oninput = () => { if (state) library(); };

  function capture() {
    const {active,replay,recording,paused} = state;
    const running = active && state.runningSettings ? state.runningSettings : prefs;
    const selectedSource = state.sources.find(item => item.id === prefs.source);
    const monitor = isMonitor(prefs.source);
    draw($('source-icon'), monitor ? 'screen' : 'window');
    $('source').title = selectedSource?.name || 'Выберите окно игры';
    let note = '';
    if (active && running.source !== prefs.source) {
      const currentSource = state.sources.find(item => item.id === running.source);
      note = 'Сейчас записывается ' + (currentSource?.name || 'предыдущий источник') + '.';
    } else if (prefs.source && !selectedSource && !active) {
      note = prefs.auto ? 'Автозапись включена. Ожидаем запуска игры.' : 'Обновите список или выберите другое окно.';
    } else if (monitor) note = 'В запись попадут все видимые окна выбранного монитора.';
    else if (prefs.auto) note = 'Автозапись включена для ' + (prefs.autoExe || selectedSource?.exe || 'этой игры') + '.';
    $('source-note').hidden = !note;
    put($('source-note'),note);
    const history = Math.max(1,running.before,running.long);
    const buffered = replay ? Math.max(0,Number(state.seconds) || 0) : 0;
    put($('seconds'),seconds(buffered));
    put($('history'),buffered > history ? 'в буфере' : 'из ' + seconds(history) + ' в буфере');
    const meter = $('meter');
    meter.setAttribute('aria-valuemax',String(history));
    meter.setAttribute('aria-valuenow',String(Math.min(history,Math.floor(buffered))));
    meter.setAttribute('aria-valuetext','Доступно ' + Math.floor(buffered) + ' с');
    meter.firstElementChild.style.width = Math.min(100,buffered / history * 100) + '%';
    put($('elapsed'),seconds(recording ? state.elapsed : 0,true));
    $('continuous').classList.toggle('recording',recording);
    const startReplay = buttonFor('replay'), record = buttonFor('record');
    const ready = active || !!selectedSource;
    const recordFirst = prefs.primary === 'record';
    startReplay.classList.toggle('accent',!replay && !recordFirst);
    record.classList.toggle('accent',!recording && recordFirst);
    record.classList.toggle('danger',recording);
    put(startReplay.querySelector('span'), replay ? 'Выключить повтор' : 'Включить повтор');
    put(record.querySelector('span'), recording ? 'Завершить' : 'Начать запись');
    draw(record.querySelector('i'),recording ? 'stop' : 'record');
    startReplay.title = record.title = ready ? '' : 'Сначала выберите источник захвата';
    for (const [name,n] of [['clip',running.before],['long',running.long]]) {
      const action = buttonFor(name);
      action.disabled = !replay || buffered === 0;
      action.classList.toggle('accent',name === 'clip' && replay);
      action.title = !replay ? 'Сначала включите мгновенный повтор' :
        n + ' с до события и ' + running.after + ' с после';
    }
    const pause = buttonFor('pause'), mark = buttonFor('mark');
    pause.hidden = mark.hidden = !recording;
    mark.disabled = !!paused;
    label(pause,(paused ? 'Продолжить' : 'Пауза') + ' · ' + prefs.keys[3]);
    label(mark,'Добавить метку · ' + prefs.keys[4]);
    draw(pause.querySelector('i'), paused ? 'play' : 'pause');
    put($('profile'),running.height+'p'+running.fps+' · '+(running.fastNvenc ? 'P2' : 'P4')+' · '+running.mbps+' Мбит/с');
    $('switch-rate').hidden = false;
    put($('switch-rate'),alternateRate() === 30 ? 'Экономный · 1080p30' : 'Обычный · 1080p60');
    const sources = running.audio === 'off' ? [] : [
      {game:'Звук игры',system:'Звук Windows'}[running.audio],
      running.mic && 'Микрофон',running.chat && 'Чат'
    ].filter(Boolean);
    put($('sound'),sources.join(' + ') || 'Без звука');
    space($('space-home'),running,running.dir === prefs.dir ? state.freeBytes : null);
    $('drops').hidden = !active || !state.drops;
    put($('drops'),'Пропущено кадров — '+(state.drops || 0));
    put($('last-message'),lastMessage);
  }
  // The host chooses full-screen vs normal window bounds. Coordinates are
  // fractions of each widget's available travel area so DPI changes are safe.
  const overlay = $('overlay');
  const widgets = ['capture','audio','clips'];
  const widgetFor = id => $('widget-'+id);
  const toggleFor = id => document.querySelector('[data-widget-toggle="'+id+'"]');
  const overlayAction = cmd => document.querySelector('[data-overlay-cmd="'+cmd+'"]');
  let overlayOpen = false, drag = null, layoutKey = '', clipKey = '', panelTarget = null;
  const clamp = (x,lo,hi) => Math.min(hi,Math.max(lo,x));
  const layoutOf = id => prefs?.overlayLayout?.[id] || {};
  function widgetBounds(id) {
    const widget = widgetFor(id), bar = $('overlay-toolbar');
    const pad = innerHeight < 630 ? 8 : 14;
    const top = bar.offsetTop + bar.offsetHeight + pad;
    return {
      left:pad, top,
      travelX:Math.max(0,innerWidth - widget.offsetWidth - 2*pad),
      travelY:Math.max(0,innerHeight - top - widget.offsetHeight - pad)
    };
  }
  function putWidget(widget,x,y) {
    widget.style.left = Math.round(x)+'px';
    widget.style.top = Math.round(y)+'px';
  }
  function arrangeOverlay() {
    if (!overlayOpen || drag) return;
    const gap = innerHeight < 630 ? 9 : 18;
    const capture = widgetFor('capture'), audio = widgetFor('audio');
    const leftHeight = capture.offsetHeight + audio.offsetHeight + (!capture.hidden && !audio.hidden ? gap : 0);
    const bounds = widgetBounds('capture');
    const room = innerHeight - bounds.top - bounds.left;
    const offsetY = Math.min(innerHeight*.065,Math.max(0,(room-leftHeight)*.35));
    for (const id of widgets) {
      const widget = widgetFor(id);
      if (widget.hidden) continue;
      const b = widgetBounds(id), saved = layoutOf(id);
      const edge = clamp(innerWidth*.025-b.left,0,45);
      let x = id === 'clips' ? b.travelX-edge : edge;
      let y = offsetY;
      if (id === 'audio' && !capture.hidden) y += capture.offsetHeight+gap;
      if (Number.isFinite(saved.x)) x = saved.x*b.travelX;
      if (Number.isFinite(saved.y)) y = saved.y*b.travelY;
      putWidget(widget,b.left+clamp(x,0,b.travelX),b.top+clamp(y,0,b.travelY));
    }
  }
  window.addEventListener('resize',arrangeOverlay);
  function saveWidget(id,fields) {
    save({overlayLayout:{...prefs.overlayLayout,[id]:{...layoutOf(id),...fields}}});
  }
  function moveWidget(id,x,y,b,commit) {
    const left = clamp(x-b.left,0,b.travelX), top = clamp(y-b.top,0,b.travelY);
    putWidget(widgetFor(id),b.left+left,b.top+top);
    if (commit) saveWidget(id,{x:left/(b.travelX || 1),y:top/(b.travelY || 1)});
  }
  for (const grip of all('[data-drag]')) {
    const id = grip.dataset.drag, widget = widgetFor(id);
    grip.onpointerdown = event => {
      if (event.button !== 0 || drag) return;
      grip.focus({preventScroll:true});
      grip.setPointerCapture(event.pointerId);
      drag = {id,pointer:event.pointerId,dx:event.clientX-widget.offsetLeft,dy:event.clientY-widget.offsetTop,b:widgetBounds(id)};
      widget.classList.add('dragging');
    };
    grip.onpointermove = event => {
      if (drag?.pointer !== event.pointerId || drag.id !== id) return;
      moveWidget(id,event.clientX-drag.dx,event.clientY-drag.dy,drag.b,false);
    };
    function finishMove(event) {
      if (drag?.pointer !== event.pointerId || drag.id !== id) return;
      const last = drag;
      drag = null;
      widget.classList.remove('dragging');
      if (event.type === 'pointerup') moveWidget(id,event.clientX-last.dx,event.clientY-last.dy,last.b,true);
      else arrangeOverlay();
    }
    grip.onpointerup = grip.onlostpointercapture = grip.onpointercancel = finishMove;
    grip.onkeydown = event => {
      const delta = {ArrowUp:[0,-1],ArrowDown:[0,1],ArrowLeft:[-1,0],ArrowRight:[1,0]}[event.key];
      if (!delta || drag) return;
      event.preventDefault();
      const step = event.shiftKey ? 40 : 10;
      moveWidget(id,widget.offsetLeft+delta[0]*step,widget.offsetTop+delta[1]*step,widgetBounds(id),true);
    };
  }
  for (const id of widgets) {
    toggleFor(id).onclick = () => saveWidget(id,{hidden:!widgetFor(id).hidden});
    document.querySelector('[data-dismiss="'+id+'"]').onclick = () => {
      toggleFor(id).focus();
      saveWidget(id,{hidden:true});
    };
  }
  $('open-overlay').onclick = () => send('overlay');
  $('overlay-reset').onclick = () => save({overlayLayout:{}});
  $('overlay-close').onclick = () => send('hide');
  let onBackdrop = false;
  overlay.onpointerdown = event => { onBackdrop = event.target === overlay && event.button === 0; };
  overlay.onclick = event => {
    if ((onBackdrop || event.detail === 0) && event.target === overlay) send('hide');
    onBackdrop = false;
  };
  function panel(id,clipId = null) {
    panelTarget = {id,clipId};
    navigate(id);
    send('show-panel');
  }
  for (const button of all('[data-panel]')) button.onclick = () => panel(button.dataset.panel);
  for (const button of all('[data-overlay-cmd]')) button.onclick = () => {
    if (!state.active && !state.sources.some(s => s.id === prefs.source)) {
      panel('home');
      return;
    }
    send(button.dataset.overlayCmd);
  };
  channels.forEach(([,name,glyph],i) => {
    const channel = el('div'), row = el('div','overlay-channel');
    const desc = el('span'), gain = el('small'), level = el('div','level');
    row.id = 'overlay-channel-'+i;
    level.id = 'overlay-peak-'+i;
    level.setAttribute('role','meter');
    level.setAttribute('aria-label',name+', уровень сигнала');
    level.setAttribute('aria-valuemin','0');
    level.setAttribute('aria-valuemax','100');
    level.append(el('span'));
    row.append(icon(glyph),desc,gain);
    channel.append(row,level);
    $('overlay-levels').append(channel);
  });
  function overlayAudio(s) {
    const names = [
      s.audio === 'off' ? '' : s.audio === 'system' ? 'Звук Windows' : 'Звук игры',
      s.audio !== 'off' && s.mic && (state.mics.find(m => m.id === s.mic)?.name || 'Микрофон'),
      s.audio === 'game' && s.chat && (state.sources.find(src => src.pid === s.chat)?.name || 'Голосовой чат')
    ];
    names.forEach((name,i) => {
      const row = $('overlay-channel-'+i), level = $('overlay-peak-'+i);
      const text = name || ['Звук игры','Микрофон','Голосовой чат'][i];
      row.classList.toggle('off',!name);
      put(row.querySelector('span'),text);
      row.title = text;
      put(row.lastChild,name ? s.volumes[i]+'%' : 'Выкл.');
      const percent = name && state.active ? clamp(Math.round(state.peaks?.[i] || 0),0,100) : 0;
      level.setAttribute('aria-valuenow',String(percent));
      level.firstChild.style.clipPath = 'inset(0 '+(100-percent)+'% 0 0)';
    });
  }
  function overlayClips() {
    const clips = (state.clips || []).slice(0,3);
    const signature = JSON.stringify(clips);
    if (signature === clipKey) return;
    clipKey = signature;
    const list = $('overlay-clips');
    list.replaceChildren();
    if (!clips.length) list.append(el('p','','Здесь появятся сохранённые моменты и записи.'));
    for (const clip of clips) {
      const button = el('button','overlay-clip'), details = el('span','details');
      const game = typeof clip.game === 'string' && clip.game ? clip.game.replace(/\.exe$/i,'') : clip.name;
      const info = [dateText(clip.date,readableDay),dateText(clip.date,readableTime)].filter(Boolean);
      details.append(el('span','',game),el('span','hint',info.join(' · ')));
      button.append(icon('play'), details, el('time','',clip.duration > 0 ? seconds(clip.duration) : '—'));
      button.title = clip.name;
      button.onclick = () => panel('gallery',clip.id);
      list.append(button);
    }
    arrangeOverlay();
  }
  function overlayCapture(s) {
    const {recording,replay,paused,elapsed} = state;
    const src = state.sources.find(x => x.id === s.source);
    const source = $('overlay-source'), status = $('overlay-record-status');
    const name = src?.name || (s.source ? 'Источник недоступен' : 'Выбрать окно игры');
    put(source.querySelector('span'),name);
    source.title = name + ' · Выбор источника';
    draw(source.firstElementChild,src?.monitor ? 'screen' : 'window');
    put($('overlay-elapsed'),seconds(recording ? elapsed : 0,true));
    put(status,recording ? (paused ? 'Пауза' : 'Идёт запись') : 'Запись видео');
    status.dataset.state = recording ? (paused ? 'pause' : 'record') : 'idle';
    const record = overlayAction('record'), pause = overlayAction('pause'), mark = overlayAction('mark');
    record.classList.toggle('danger',recording);
    put(record.querySelector('span'),recording ? 'Завершить' : 'Начать запись');
    draw(record.querySelector('i'),recording ? 'stop' : 'record');
    pause.disabled = !recording;
    mark.disabled = !recording || paused;
    draw(pause.firstElementChild,paused ? 'play' : 'pause');
    const toggle = overlayAction('replay');
    toggle.setAttribute('aria-pressed',String(!!replay));
    toggle.title = replay ? 'Выключить повтор' : 'Включить повтор';
    put($('overlay-buffer'),replay ? seconds(state.seconds)+' / '+seconds(Math.max(s.long,s.before)) : 'Выключен');
    for (const [i,cmd] of keyActions.slice(0,5).entries()) {
      const button = overlayAction(cmd), key = prefs.keys[i];
      const text = cmd === 'pause' && paused ? 'Продолжить' : actionNames[cmd];
      label(button,text+' · '+key);
      const shortcut = button.querySelector('kbd');
      if (shortcut) {
        put(shortcut,key);
        shortcut.hidden = key.length > 10;
      }
      if (i < 2) button.disabled = !replay || !state.seconds;
    }
  }
  function drawOverlay() {
    const s = state.active && state.runningSettings ? state.runningSettings : prefs;
    put($('overlay-clock'),readableTime.format(new Date()));
    const signature = JSON.stringify([prefs.overlayLayout,prefs.theme,prefs.layout,prefs.keys]);
    const changed = signature !== layoutKey;
    if (changed) {
      layoutKey = signature;
      for (const id of widgets) {
        widgetFor(id).hidden = layoutOf(id).hidden === true;
        toggleFor(id).setAttribute('aria-pressed',String(!widgetFor(id).hidden));
      }
    }
    if (!widgetFor('capture').hidden) overlayCapture(s);
    if (!widgetFor('audio').hidden) overlayAudio(s);
    if (!widgetFor('clips').hidden) overlayClips();
    if (changed) arrangeOverlay();
  }
  function setOverlay(open) {
    if (overlayOpen === open) return;
    overlayOpen = open;
    layoutKey = '';
    drag = null;
    onBackdrop = false;
    all('.widget.dragging').forEach(w => w.classList.remove('dragging'));
    if (open) all('dialog[open]').forEach(dialog => dialog.close());
    document.documentElement.classList.toggle('overlay-active',open);
    document.body.classList.toggle('overlay-active',open);
    overlay.hidden = !open;
    if (open) toggleFor('capture').focus({preventScroll:true});
  }
  let fullKey = '';
  function render(force = false) {
    const {active,replay,recording,paused,runningSettings} = state;
    const key = JSON.stringify([prefs,state.sources,state.mics]);
    if (force || key !== fullKey) {
      fullKey = key;
      devices();
      $('open-overlay').title = 'Оверлей · ' + prefs.keys[5];
      settingsControls.forEach(input => setValue(input,prefs[input.dataset.pref]));
      setValue($('resolution'),prefs.height);
      for (const button of speedButtons) {
        const selected = !prefs.fastNvenc && prefs.height === 1080 && prefs.fps === Number(button.dataset.fps);
        button.setAttribute('aria-pressed',String(selected));
      }
      $('light60').setAttribute('aria-pressed',String(!!prefs.fastNvenc && prefs.height === 1080 && prefs.fps === 60 && prefs.mbps === 25));
      put($('dir'),prefs.dir);
      mixer();
      bindings();
      appearance();
    }
    if (overlayOpen) { drawOverlay(); return; }
    const encoderChange = active && runningSettings && !!runningSettings.fastNvenc !== !!prefs.fastNvenc;
    const changes = encoderChange || (active && runningSettings && modeFields.some(field =>
      JSON.stringify(prefs[field]) !== JSON.stringify(runningSettings[field])));
    const newMode = changes && (encoderChange || runningSettings.height !== prefs.height || runningSettings.fps !== prefs.fps);
    const modeName = s => s.height + 'p' + s.fps + (s.fastNvenc ? ' P2' : ' P4');
    put($('pending'),changes && runningSettings.audio !== 'off' && runningSettings.mic && !prefs.mic ?
      'Микрофон продолжает запись до остановки захвата. Новые настройки применятся при следующем запуске.' :
      newMode ? 'Сейчас ' + modeName(runningSettings) + '. При следующем запуске захвата — ' + modeName(prefs) + '.' :
      'Изменения вступят в силу после остановки захвата.');
    $('pending').hidden = !changes || !['home','audio','quality'].includes(current);
    const status = $('status');
    status.dataset.state = paused ? 'pause' : recording ? 'record' : replay ? 'live' : 'idle';
    const pieces = [];
    if (recording) pieces.push(paused ? 'Запись на паузе' : 'Идёт запись');
    if (replay) pieces.push('Повтор включён');
    put(status,pieces.join(' · ') || (active ? 'Запуск…' : 'Ожидание'));
    put($('count'),state.clips?.length || '');
    if (current === 'home') capture();
    if (current === 'quality') {
      const estimated = bytesPerHour({...prefs,...recommended});
      put($('preset-space'),'Около ' + gb(estimated) + ' ГБ/ч с выбранными дорожками');
      space($('space-quality'),prefs,state.freeBytes);
    }
    if (current === 'gallery') library();
    if (current === 'audio') {
      channels.forEach((_,i) => {
        const value = active ? Math.min(100,Math.max(0,state.peaks?.[i] || 0)) : 0;
        $('peak'+i).firstChild.style.clipPath = 'inset(0 ' + (100-value) + '% 0 0)';
      });
    }
  }
  window.update = next => {
    if (!next?.settings) return;
    state = next;
    prefs = next.settings;
    setOverlay(!!next.overlay);
    if (next.message && (next.message !== lastMessage || next.messageId !== lastMessageId)) {
      lastMessage = next.message;
      lastMessageId = next.messageId;
      toast(next.message);
    }
    render();
    if (!overlayOpen && panelTarget) {
      const {id,clipId} = panelTarget;
      panelTarget = null;
      $(id === 'home' ? 'source' : 'heading').focus({preventScroll:true});
      if (clipId) {
        const clip = state.clips.find(x => x.id === clipId);
        if (clip) openClip(clip);
        else toast('Файл недоступен. Обновите галерею.');
      }
    }
  };
})();

