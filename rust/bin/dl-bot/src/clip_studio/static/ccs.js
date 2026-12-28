(() => {
  'use strict'
  const base = document.body.dataset.base || '/community-clips'
  const toastBox = document.getElementById('ccs-toast')
  let toastTimer = null

  function toast(text, bad) {
    if (!toastBox || !text) return
    toastBox.textContent = text
    toastBox.classList.toggle('is-bad', !!bad)
    toastBox.classList.add('is-on')
    clearTimeout(toastTimer)
    toastTimer = setTimeout(() => toastBox.classList.remove('is-on'), Math.max(5000, text.length * 80))
  }

  const stale = new Set()
  let flushTimer = null

  function isEdited(field) {
    if (!field.name || field.name === 'ids[]' || field.type === 'hidden') return false
    if (field.type === 'checkbox' || field.type === 'radio') return field.checked !== field.defaultChecked
    return field.value !== field.defaultValue
  }

  function editedFields(root) {
    return Array.from(root.querySelectorAll('input, textarea')).filter(isEdited)
  }

  function isPlaying(root) {
    return Array.from(root.querySelectorAll('video')).some((video) => !video.paused && !video.ended)
  }

  function hasFocus(root) {
    const active = document.activeElement
    return root.contains(active) && !active.closest('.ccs-copy, a[href], video')
  }

  function isBusy(root) {
    return isPlaying(root)
      || root.contains(document.fullscreenElement)
      || !!root.querySelector('.ccs-reject[open], [aria-busy="true"]')
      || editedFields(root).length > 0
      || hasFocus(root)
  }

  function twin(root, field) {
    return field.id ? root.querySelector(`#${CSS.escape(field.id)}`) : null
  }

  function keepDrafts(old, next, sent) {
    for (const box of old.querySelectorAll('details[open]')) {
      const field = box.querySelector('textarea')
      if (!field || (sent && sent.contains(field))) continue
      const fresh = twin(next, field)
      if (fresh) fresh.closest('details').open = true
    }
    for (const field of editedFields(old)) {
      if (sent && sent.contains(field)) continue
      const fresh = twin(next, field)
      if (fresh) fresh.value = field.value
    }
    for (const pick of old.querySelectorAll('input[name="ids[]"]:checked')) {
      const fresh = next.querySelector(`input[name="ids[]"][value="${pick.value}"]`)
      if (fresh) fresh.checked = true
    }
  }

  function keepVideos(old, next) {
    for (const video of old.querySelectorAll('video')) {
      const src = video.getAttribute('src')
      const fresh = Array.from(next.querySelectorAll('video')).find((item) => item.getAttribute('src') === src)
      if (fresh && video.currentTime > 0) fresh.replaceWith(video)
    }
  }

  function keepFocus(active, next) {
    if (!active || active === document.activeElement) return
    const link = active.getAttribute('href')
    const again = twin(next, active)
      || (link && Array.from(next.querySelectorAll('a[href]')).find((item) => item.getAttribute('href') === link))
      || (next.contains(active) && active)
    if (again) again.focus({ preventScroll: true })
  }

  function replaceRegion(current, next, sent) {
    const active = current.contains(document.activeElement) ? document.activeElement : null
    keepDrafts(current, next, sent)
    current.replaceWith(next)
    keepVideos(current, next)
    keepFocus(active, next)
    watchPosters(next)
  }

  function adoptRevision(current, next) {
    for (const form of current.querySelectorAll('form[data-api]')) {
      const fresh = Array.from(next.querySelectorAll('form[data-api]')).find((item) => item.dataset.api === form.dataset.api)
      const rev = form.querySelector('input[name="rev"]')
      const freshRev = fresh && fresh.querySelector('input[name="rev"]')
      if (rev && freshRev) rev.value = freshRev.value
    }
  }

  function outrunsPage(current, next) {
    return next.dataset.kind === 'project'
      && next.dataset.rev !== current.dataset.rev
      && !!next.querySelector('form')
  }

  function swap(html, origin, sent) {
    const tpl = document.createElement('template')
    tpl.innerHTML = html.trim()
    let first = null
    for (const next of Array.from(tpl.content.children)) {
      const current = next.id && document.getElementById(next.id)
      if (!current || (!origin && outrunsPage(current, next))) continue
      const own = !!origin && current.contains(origin)
      if (current.dataset.row && !own && isBusy(current)) {
        if (origin) adoptRevision(current, next)
        markStale(current.id)
        continue
      }
      replaceRegion(current, next, own ? sent : null)
      first = first || next
    }
    const search = document.querySelector('[data-card-search]')
    if (search) searchCards(search)
    updateBulk()
    return first
  }

  function canFlush() {
    return Array.from(stale).some((id) => {
      const el = document.getElementById(id)
      return !el || !isBusy(el)
    })
  }

  function scheduleFlush() {
    if (stale.size && !flushTimer) flushTimer = setTimeout(flushStale, 250)
  }

  function markStale(id) {
    stale.add(id)
    scheduleFlush()
  }

  function markAllStale() {
    document.querySelectorAll('[data-row]').forEach((el) => markStale(el.id))
  }

  async function flushStale() {
    try {
      for (const id of Array.from(stale)) {
        const el = document.getElementById(id)
        if (el && isBusy(el)) continue
        stale.delete(id)
        if (el) await refresh(el)
      }
    } finally {
      flushTimer = null
      if (canFlush()) scheduleFlush()
    }
  }

  async function refresh(el) {
    const data = await call('GET', el.dataset.row)
    if (data.ok && data.html) swap(data.html)
  }

  async function refreshOwn(form) {
    const region = form.closest('[data-kind="clip"][data-row], [data-kind="publication"][data-row], #queue')
    if (!region) return false
    const data = await call('GET', region.dataset.row)
    if (!data.ok || !data.html) return false
    swap(data.html, form)
    return true
  }

  ;['focusout', 'pause', 'ended', 'toggle', 'input', 'change', 'fullscreenchange'].forEach((name) => {
    document.addEventListener(name, scheduleFlush, true)
  })

  function hasOtherDrafts(form) {
    const regions = Array.from(document.querySelectorAll('[data-row]'))
    const drafts = editedFields(document.getElementById('inhalt') || document.body).filter((field) => !form.contains(field))
    const picks = form.hasAttribute('data-bulk') ? 0 : document.querySelectorAll('input[name="ids[]"]:checked').length
    const playing = regions.some((region) => !region.contains(form) && isPlaying(region))
    return drafts.length > 0 || picks > 0 || playing
  }

  function reloadWith(text) {
    if (text) {
      try { sessionStorage.setItem('ccs-toast', text) } catch (_) {}
    }
    location.reload()
  }

  function clearPicks(form) {
    form.reset()
    form.querySelectorAll('details[open]').forEach((box) => { box.open = false })
    document.querySelectorAll('input[name="ids[]"]:checked').forEach((pick) => { pick.checked = false })
  }

  async function call(method, url, body) {
    const init = { method, credentials: 'same-origin', headers: { Accept: 'application/json' } }
    if (body !== undefined) {
      init.headers['Content-Type'] = 'application/json'
      init.body = JSON.stringify(body)
    }
    let res
    try {
      res = await fetch(url, init)
    } catch (_) {
      return { ok: false, error: 'Keine Verbindung. Bitte erneut versuchen.' }
    }
    try {
      return await res.json()
    } catch (_) {
      return { ok: false, error: 'Unerwartete Antwort vom Server. Bitte Seite neu laden.' }
    }
  }

  function apply(data, form, origin) {
    if (!data || !data.ok) {
      toast((data && data.error) || 'Das hat nicht geklappt.', true)
      return null
    }
    if (data.redirect) {
      location.href = data.redirect
      return null
    }
    if (data.reload || (data.refresh && !hasOtherDrafts(form))) {
      reloadWith(data.toast)
      return null
    }
    if (typeof data.rev === 'number') {
      document.querySelectorAll('[data-rev]').forEach((el) => {
        if (el.tagName === 'INPUT') el.value = String(data.rev)
        else el.dataset.rev = String(data.rev)
      })
    }
    const swapped = data.html ? swap(data.html, form || origin, form) : null
    if (data.refresh && form.hasAttribute('data-bulk')) {
      clearPicks(form)
      markAllStale()
    }
    if (data.reset && form) form.reset()
    toast(data.toast)
    updateBulk()
    return swapped
  }

  function collect(form, submitter) {
    const out = {}
    for (const el of form.elements) {
      if (!el.name || el.matches(':disabled') || el.type === 'file') continue
      if ((el.type === 'submit' || el.tagName === 'BUTTON') && el !== submitter) continue
      const list = el.name.endsWith('[]')
      const key = list ? el.name.slice(0, -2) : el.name
      if ((el.type === 'checkbox' || el.type === 'radio') && !el.checked) {
        if (list && !(key in out)) out[key] = []
        if (el.type === 'checkbox' && !list && !(key in out)) out[key] = false
        continue
      }
      let value = el.value
      if (el.type === 'checkbox' && !list && value === 'true') value = true
      else if ('int' in el.dataset) value = value === '' ? null : Number(value)
      else if ('id' in el.dataset) value = value === '' ? null : value
      if (list) (out[key] = out[key] || []).push(value)
      else out[key] = value
    }
    return out
  }

  async function submitApi(form, submitter) {
    const question = submitter?.dataset.confirm || form.dataset.confirm
    if (question && !confirm(question)) return
    const [method, url] = form.dataset.api.split(' ')
    const body = collect(form, submitter)
    if (form.hasAttribute('data-bulk') && !(body.ids || []).length) {
      toast('Bitte zuerst Clips auswählen.', true)
      return
    }
    form.setAttribute('aria-busy', 'true')
    const data = await call(method, url, body)
    form.removeAttribute('aria-busy')
    if (data.stale && await refreshOwn(form)) {
      toast(url.includes('/publications/')
        ? 'Das hat sich inzwischen geändert. Du siehst jetzt den neuen Stand.'
        : 'Das hat sich inzwischen geändert. Du siehst jetzt den neuen Stand, bitte prüf ihn und versuch es noch einmal.', true)
      return
    }
    apply(data, form)
    if (data.ok) setDirty(form, false)
    scheduleFlush()
  }

  function setDirty(form, dirty) {
    if (!('dirty' in form.dataset)) return
    form.classList.toggle('is-dirty', dirty)
    const hint = form.querySelector('[data-dirty-hint]')
    if (hint) hint.hidden = !dirty
  }

  function markDirty(event) {
    const form = event.target.form
    if (form) setDirty(form, true)
  }

  document.addEventListener('input', markDirty)

  function searchCards(input) {
    const needle = input.value.trim().toLowerCase()
    let shown = 0
    document.querySelectorAll('.ccs-grid .ccs-card').forEach((card) => {
      const hit = !needle || card.textContent.toLowerCase().includes(needle)
      card.hidden = !hit
      if (hit) shown += 1
    })
    const empty = document.querySelector('[data-card-search-empty]')
    if (empty) empty.hidden = shown > 0 || !needle
  }

  document.addEventListener('input', (event) => {
    if ('cardSearch' in event.target.dataset) searchCards(event.target)
  })

  document.addEventListener('keydown', (event) => {
    if (event.key === 'Enter' && 'cardSearch' in event.target.dataset) event.preventDefault()
  })

  async function sha256Hex(buffer) {
    const digest = await crypto.subtle.digest('SHA-256', buffer)
    return Array.from(new Uint8Array(digest), (b) => b.toString(16).padStart(2, '0')).join('')
  }

  const wait = (ms) => new Promise((resolve) => setTimeout(resolve, ms))

  function storeGet(key) {
    try { return localStorage.getItem(key) } catch (_) { return null }
  }

  function storeSet(key, value) {
    try {
      if (value === null) localStorage.removeItem(key)
      else localStorage.setItem(key, value)
    } catch (_) {}
  }

  async function startUpload(kind, file) {
    const key = `ccs-up:${kind}:${file.name}:${file.size}:${file.lastModified}`
    const known = storeGet(key)
    if (known) {
      const status = await call('GET', `${base}/api/uploads/${known}`)
      if (status.ok) return { id: known, received: status.received, key, chunk: status.chunk }
      storeSet(key, null)
    }
    const started = await call('POST', `${base}/api/uploads`, { kind, size: file.size, name: file.name })
    if (!started.ok) throw new Error(started.error || 'Upload konnte nicht starten.')
    storeSet(key, started.id)
    return { id: started.id, received: 0, key, chunk: started.chunk }
  }

  async function sendChunks(file, state, progress) {
    const size = state.chunk
    if (!Number.isInteger(size) || size <= 0) throw new Error('Upload konnte nicht starten.')
    let offset = state.received
    let failures = 0
    while (offset < file.size) {
      const slice = await file.slice(offset, Math.min(offset + size, file.size)).arrayBuffer()
      const hash = await sha256Hex(slice)
      let data
      try {
        const res = await fetch(`${base}/api/uploads/${state.id}?offset=${offset}`, {
          method: 'PUT',
          credentials: 'same-origin',
          headers: { 'Content-Type': 'application/octet-stream', 'x-chunk-sha256': hash },
          body: slice,
        })
        data = await res.json()
      } catch (_) {
        data = null
      }
      if (data && typeof data.received === 'number') {
        offset = data.received
        failures = 0
      } else {
        failures += 1
        if (failures > 5) throw new Error((data && data.error) || 'Upload unterbrochen. Erneut auswählen, er setzt dann fort.')
        await wait(1000 * failures)
      }
      progress.value = Math.round((offset / file.size) * 100)
    }
  }

  async function submitUpload(form) {
    const input = form.querySelector('input[type=file]:not([data-extra-upload])')
    const file = input && input.files && input.files[0]
    if (!file) return
    const button = form.querySelector('button:not([type=button])')
    const progress = form.querySelector('progress')
    button.disabled = true
    progress.hidden = false
    progress.value = 0
    try {
      const body = collect(form)
      const keys = []
      for (const extra of form.querySelectorAll('input[type=file][data-extra-upload]')) {
        const extraFile = extra.files && extra.files[0]
        if (!extraFile) continue
        const extraState = await startUpload(extra.dataset.extraUpload, extraFile)
        await sendChunks(extraFile, extraState, progress)
        body[extra.dataset.field] = extraState.id
        keys.push(extraState.key)
      }
      progress.value = 0
      const state = await startUpload(form.dataset.upload, file)
      await sendChunks(file, state, progress)
      body.upload_id = state.id
      keys.push(state.key)
      const data = await call('POST', form.dataset.finish, body)
      if (data.ok) keys.forEach((key) => storeSet(key, null))
      apply(data, form)
    } catch (error) {
      toast(error.message, true)
    } finally {
      button.disabled = false
      progress.hidden = true
    }
  }

  function wantsUpload(form) {
    if (!form.dataset.upload) return false
    return !('choice' in form.dataset) || form.elements.source.value === 'file'
  }

  document.addEventListener('submit', (event) => {
    const form = event.target
    if (wantsUpload(form)) {
      event.preventDefault()
      submitUpload(form)
    } else if (form.dataset.api) {
      event.preventDefault()
      submitApi(form, event.submitter)
    }
  })

  const choiceForm = document.querySelector('form[data-choice]')

  function syncChoice() {
    choiceForm.querySelectorAll('[data-choice-for]').forEach((group) => {
      const active = group.dataset.choiceFor === choiceForm.elements.source.value
      group.hidden = !active
      group.disabled = !active
    })
  }

  if (choiceForm) {
    choiceForm.addEventListener('change', syncChoice)
    choiceForm.addEventListener('reset', () => setTimeout(syncChoice))
    window.addEventListener('pageshow', syncChoice)
    syncChoice()
  }

  document.addEventListener('click', async (event) => {
    const button = event.target.closest('[data-copy]')
    const field = button && document.getElementById(button.dataset.copy)
    if (!field) return
    try {
      await navigator.clipboard.writeText(field.value)
      toast('Link kopiert.')
    } catch (_) {
      field.select()
      toast('Kopieren hat nicht geklappt. Der Link ist markiert.', true)
    }
  })

  document.addEventListener('toggle', (event) => {
    const box = event.target
    if (!box.open || !box.matches('.ccs-reject')) return
    const reason = box.querySelector('textarea')
    if (reason) reason.focus({ preventScroll: true })
  }, true)

  document.addEventListener('click', async (event) => {
    const button = event.target.closest('[data-move]')
    if (!button) return
    const list = button.closest('[data-order-form]')
    const section = button.closest('[data-rev]')
    const item = button.closest('[data-clip]')
    if (!list || !section || !item) return
    const ids = Array.from(list.querySelectorAll('[data-clip]'), (li) => Number(li.dataset.clip))
    const index = ids.indexOf(Number(item.dataset.clip))
    const move = button.dataset.move
    if (move === 'remove') ids.splice(index, 1)
    else {
      const target = move === 'up' ? index - 1 : index + 1
      if (target < 0 || target >= ids.length) return
      ;[ids[index], ids[target]] = [ids[target], ids[index]]
    }
    const data = await call('POST', list.dataset.orderForm, { rev: Number(section.dataset.rev), clip_ids: ids })
    const fresh = apply(data, null, list)
    if (fresh) {
      const again = fresh.querySelector(`[data-clip="${item.dataset.clip}"] [data-move="${move}"]:not([disabled])`)
      ;(again || fresh).focus({ preventScroll: true })
    }
  })

  const bulk = document.getElementById('ccs-bulk')

  function updateBulk() {
    if (!bulk) return
    const count = document.querySelectorAll('input[name="ids[]"]:checked').length
    bulk.classList.toggle('is-active', count > 0)
    const label = bulk.querySelector('.ccs-bulk-count')
    if (label) label.textContent = `${count} ausgewählt`
  }

  function showFileName(input) {
    const label = document.querySelector(`[data-file-name="${input.id}"]`)
    if (!label) return
    const file = input.files && input.files[0]
    label.textContent = file ? file.name : 'Keine Datei ausgewählt'
  }

  document.addEventListener('change', (event) => {
    markDirty(event)
    if (event.target.name === 'ids[]') updateBulk()
    if (event.target.type === 'file') showFileName(event.target)
  })

  document.addEventListener('reset', (event) => {
    setTimeout(() => event.target.querySelectorAll('input[type=file]').forEach(showFileName))
  })

  function markRow(row) {
    if (row.kind === 'clip') {
      markStale(`clip-${row.id}`)
      markStale('queue')
      return
    }
    if (row.kind === 'publication') markStale('project-steps')
    const id = row.kind === 'publication' ? 'publication' : 'project-steps'
    const el = document.getElementById(id)
    if (el && el.dataset.id === String(row.id)) markStale(id)
  }

  if (document.querySelector('[data-row]') && 'EventSource' in window) {
    const source = new EventSource(`${base}/api/events`)
    source.addEventListener('row', (event) => {
      let row
      try { row = JSON.parse(event.data) } catch (_) { return }
      markRow(row)
    })
    source.addEventListener('reload', markAllStale)
    let connected = false
    source.addEventListener('open', () => {
      if (connected) markAllStale()
      connected = true
    })
  }

  function dropVideo(video) {
    const note = document.createElement('div')
    note.className = 'ccs-video ccs-video-empty'
    note.textContent = 'Das Video lässt sich gerade nicht laden.'
    video.replaceWith(note)
  }

  function watchPosters(root) {
    root.querySelectorAll('img[data-poster]').forEach((image) => {
      if (image.complete && image.currentSrc && !image.naturalWidth) image.remove()
    })
    root.querySelectorAll('video[poster]').forEach((video) => {
      const probe = new Image()
      probe.onerror = () => {
        video.removeAttribute('poster')
        if (video.preload === 'none') video.preload = 'metadata'
      }
      probe.src = video.poster
    })
  }

  document.addEventListener('error', (event) => {
    if (event.target.matches?.('img[data-poster]')) event.target.remove()
    else if (event.target.matches?.('video.ccs-video')) dropVideo(event.target)
  }, true)
  watchPosters(document)

  try {
    const pending = sessionStorage.getItem('ccs-toast')
    if (pending) {
      sessionStorage.removeItem('ccs-toast')
      toast(pending)
    }
  } catch (_) {}
  updateBulk()

  const tabs = document.querySelector('.ccs-nav')
  const current = tabs?.querySelector('[aria-current="page"]')
  if (current) tabs.scrollLeft = current.offsetLeft - (tabs.clientWidth - current.offsetWidth) / 2
})()
