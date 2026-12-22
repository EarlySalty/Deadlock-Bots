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
    toastTimer = setTimeout(() => toastBox.classList.remove('is-on'), 5000)
  }

  function swap(html) {
    const tpl = document.createElement('template')
    tpl.innerHTML = html.trim()
    let first = null
    for (const next of Array.from(tpl.content.children)) {
      const current = next.id && document.getElementById(next.id)
      if (!current) continue
      current.replaceWith(next)
      first = first || next
    }
    return first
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

  function apply(data, form) {
    if (!data || !data.ok) {
      toast((data && data.error) || 'Das hat nicht geklappt.', true)
      return null
    }
    if (data.redirect) {
      location.href = data.redirect
      return null
    }
    if (data.reload) {
      if (data.toast) {
        try { sessionStorage.setItem('ccs-toast', data.toast) } catch (_) {}
      }
      location.reload()
      return null
    }
    if (typeof data.rev === 'number') {
      document.querySelectorAll('[data-rev]').forEach((el) => {
        if (el.tagName === 'INPUT') el.value = String(data.rev)
        else el.dataset.rev = String(data.rev)
      })
    }
    const swapped = data.html ? swap(data.html) : null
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
    if (form.dataset.confirm && !confirm(form.dataset.confirm)) return
    const [method, url] = form.dataset.api.split(' ')
    const body = collect(form, submitter)
    if (form.hasAttribute('data-bulk') && !(body.ids || []).length) {
      toast('Bitte zuerst Clips auswählen.', true)
      return
    }
    form.setAttribute('aria-busy', 'true')
    const data = await call(method, url, body)
    form.removeAttribute('aria-busy')
    apply(data, form)
    if (data && data.ok) setDirty(form, false)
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
    const fresh = apply(data)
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

  async function refresh(el) {
    if (!el || el.contains(document.activeElement)) return
    const data = await call('GET', el.dataset.row)
    if (data.ok && data.html) swap(data.html)
  }

  if (document.querySelector('[data-live], #publication') && 'EventSource' in window) {
    const source = new EventSource(`${base}/api/events`)
    source.addEventListener('row', (event) => {
      let row
      try { row = JSON.parse(event.data) } catch (_) { return }
      const id = row.kind === 'clip' ? `clip-${row.id}` : row.kind === 'publication' ? 'publication' : null
      const el = id && document.getElementById(id)
      if (el && el.dataset.id === String(row.id)) refresh(el)
    })
  }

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
