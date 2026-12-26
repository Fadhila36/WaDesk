// Injected Agent for WaDesk MCP tools and WhatsApp Web automation
(function () {
    if (window.wadeskAgent) { return; }

    function q(sel, parent) { try { return (parent || document).querySelector(sel); } catch (e) { return null; } }
    function qa(sel, parent) { try { return Array.prototype.slice.call((parent || document).querySelectorAll(sel)); } catch (e) { return []; } }

    function getMediaThumbnail(imgEl, maxDim) {
        if (!imgEl) return null;
        try {
            var canvas = document.createElement('canvas');
            var w = imgEl.naturalWidth || imgEl.width || 300;
            var h = imgEl.naturalHeight || imgEl.height || 300;
            if (w <= 0 || h <= 0) return null;

            maxDim = maxDim || 400;
            if (w > maxDim || h > maxDim) {
                if (w > h) {
                    h = Math.round((h * maxDim) / w);
                    w = maxDim;
                } else {
                    w = Math.round((w * maxDim) / h);
                    h = maxDim;
                }
            }
            canvas.width = Math.max(1, w);
            canvas.height = Math.max(1, h);
            var ctx = canvas.getContext('2d');
            ctx.drawImage(imgEl, 0, 0, w, h);
            return canvas.toDataURL('image/jpeg', 0.7);
        } catch (e) {
            return null;
        }
    }

    function extractMediaInfo(el, includeMedia, maxDim) {
        // Cek video
        var videoPlay = q('[data-testid="video-play"], [data-icon="video-play"], [data-icon="status-video"], [data-testid="media-video"], [data-testid="video-thumb"], video', el);
        var videoDuration = q('[data-testid="video-duration"]', el);
        if (!videoDuration) {
            var spans = qa('span', el);
            for (var i = 0; i < spans.length; i++) {
                var txt = (spans[i].textContent || '').trim();
                if (/^\d{1,2}:\d{2}$/.test(txt)) {
                    videoDuration = spans[i];
                    break;
                }
            }
        }

        // Cek audio / voice note
        var audioPlay = q('[data-testid="audio-player"], [data-testid="ptt-play-button"], [data-icon="audio-play"], [data-icon="voice-note"], audio', el);
        if (audioPlay && !videoPlay) {
            var audioDuration = q('[data-testid="audio-duration"]', el);
            return {
                type: 'audio',
                duration: audioDuration ? audioDuration.textContent.trim() : (videoDuration ? videoDuration.textContent.trim() : '')
            };
        }

        // Cek document
        var docThumb = q('[data-testid="document-thumb"], [data-icon="document"], [data-testid="msg-document"]', el);
        if (docThumb) {
            var titleEl = q('span[title]', el) || q('[data-testid="document-title"]', el);
            return {
                type: 'document',
                filename: titleEl ? (titleEl.getAttribute('title') || titleEl.textContent || '').trim() : ''
            };
        }

        // Cek sticker
        var stickerEl = q('[data-testid="sticker"], img.sticker', el);
        if (stickerEl) {
            var stickerImg = q('img', el);
            return {
                type: 'sticker',
                data_url: includeMedia ? getMediaThumbnail(stickerImg, maxDim) : null
            };
        }

        // Cek visual image / video
        var imgList = qa('img', el);
        var mediaImg = null;
        for (var j = 0; j < imgList.length; j++) {
            var img = imgList[j];
            if (img.classList.contains('wa-emoji') || img.classList.contains('emoji')) continue;
            if (img.getAttribute('data-plain-text')) continue;
            var nw = img.naturalWidth || img.width || 0;
            var nh = img.naturalHeight || img.height || 0;
            if (nw > 0 && nw <= 32 && nh > 0 && nh <= 32) continue;
            mediaImg = img;
            break;
        }

        if (videoPlay) {
            return {
                type: 'video',
                duration: videoDuration ? videoDuration.textContent.trim() : '',
                data_url: includeMedia ? getMediaThumbnail(mediaImg, maxDim) : null
            };
        }

        if (mediaImg || q('[data-testid="media-image"], [data-testid="image-thumb"]', el)) {
            return {
                type: 'image',
                mime_type: 'image/jpeg',
                data_url: includeMedia ? getMediaThumbnail(mediaImg, maxDim) : null
            };
        }

        return null;
    }

    function chatRows(parent) {
        var rows = qa('[data-testid="cell-frame-container"]', parent);
        return rows.length ? rows : qa('#pane-side [role="listitem"], #pane-side [role="row"]');
    }

    function titleOf(el) {
        return el ? (el.getAttribute('title') || el.textContent || '').trim() : '';
    }

    function activeChat() {
        return titleOf(q('#main header [data-testid="conversation-info-header-chat-title"]') ||
            q('#main header span[title]') || q('header [data-testid="conversation-info-header-chat-title"]'));
    }

    function composerBox() {
        return q('#main footer div[contenteditable="true"]') || q('[data-testid="conversation-compose-box-input"]');
    }

    async function waitFor(check, ms) {
        var end = Date.now() + ms;
        do {
            if (check()) return true;
            await new Promise(function(resolve) { setTimeout(resolve, 50); });
        } while (Date.now() < end);
        return false;
    }

    function pause(ms) {
        return new Promise(function(resolve) { setTimeout(resolve, ms); });
    }

    function searchBox() {
        return q('[data-testid="chat-list-search"] [contenteditable="true"]') ||
            q('div[contenteditable="true"][data-tab="3"]');
    }

    function boxText(el) {
        return (el.textContent || '').replace(/\s+/g, ' ').trim();
    }

    function isEmpty(el) {
        return !boxText(el) && !el.querySelector('img');
    }

    // Results can stay on screen for a moment after the search box is cleared. Measured with
    // performance.now(), which does not jump when the computer's clock is changed.
    var RESULTS_LINGER = 3000;
    var lastSearch = -Infinity, watchingSearch = false;

    function searchHasText() {
        var box = searchBox();
        if (!box || isEmpty(box)) return false;
        lastSearch = performance.now();
        return true;
    }

    // Follows a search until the box is empty, so one that starts and ends between two polls is noticed.
    function watchSearch() {
        if (watchingSearch || !searchHasText()) return;
        watchingSearch = true;
        setTimeout(function() { watchingSearch = false; watchSearch(); }, 250);
    }

    // Rich editors may cancel the input event, but not keyup.
    ['input', 'keyup'].forEach(function(type) {
        document.addEventListener(type, function(event) {
            var box = searchBox();
            if (box && box.contains(event.target)) watchSearch();
        }, true);
    });

    function focusBox(el) {
        el.focus();
        return el.contains(document.activeElement);
    }

    // Empties an editable only while owned() still vouches for its content.
    async function clearOwned(find, owned) {
        for (var attempt = 0; attempt < 2; attempt++) {
            var el = find();
            if (!el || isEmpty(el)) return true;
            if (!owned() || !focusBox(el)) return false;
            var selection = window.getSelection();
            selection.selectAllChildren(el);
            // Rich editors pick up the new selection asynchronously.
            await pause(50);
            if (find() !== el || !owned()) return false;
            if (selection.isCollapsed || !el.contains(selection.anchorNode) || !el.contains(selection.focusNode)) continue;
            document.execCommand('delete');
            if (await waitFor(function() { return isEmpty(el); }, 500)) return true;
        }
        return false;
    }

    function rowTitle(row) {
        return titleOf(q('[data-testid="cell-frame-title"] span', row) || q('span[title]', row));
    }

    function matchingRows(target) {
        return chatRows().filter(function(row) { return rowTitle(row).toLowerCase() === target; });
    }

    function listScroller() {
        var el = chatRows()[0];
        while (el && (el = el.parentElement)) {
            if (el.scrollHeight > el.clientHeight + 1 && /auto|scroll|overlay/.test(getComputedStyle(el).overflowY)) return el;
        }
        return null;
    }

    // The host sets the deadline when it dispatches the call. A script that was queued behind a
    // blocked page must not act after the host has given up. Too far ahead means a bad clock.
    function expired(deadline) {
        var left = deadline - Date.now();
        return typeof deadline !== 'number' || !(left > 0 && left <= 20000);
    }

    // What an editable shows. Emoji may be rendered as images.
    function rendered(node) {
        if (node.nodeType === 3) return node.data.replace(/\u00a0/g, ' ');
        if (node.nodeName === 'IMG') {
            return node.getAttribute('data-plain-text') || node.alt || '\ufffc' + node.getAttribute('src');
        }
        return Array.prototype.map.call(node.childNodes, rendered).join('');
    }

    // Like innerText, but with emoji images replaced by their text. Null if an image has none.
    function composedText(root) {
        if (qa('img', root).some(function(img) { return !img.getAttribute('data-plain-text') && !img.alt; })) return null;
        var out = '', started = false, lineBreak = false;
        function add(text) {
            if (lineBreak) out += '\n';
            lineBreak = false;
            started = true;
            out += text;
        }
        function walk(node) {
            if (node.nodeType === 3 || node.nodeName === 'IMG') {
                var text = rendered(node);
                if (text) add(text);
            } else if (node.nodeName === 'BR') {
                add('');
                lineBreak = true;
            } else if (node.nodeType === 1) {
                // A <br> that ends a block only holds its line open, so the two breaks count once.
                var block = node !== root && !/^(inline|contents|none)/.test(getComputedStyle(node).display);
                if (block && started) lineBreak = true;
                Array.prototype.forEach.call(node.childNodes, walk);
                if (block && started) lineBreak = true;
            }
        }
        walk(root);
        return out;
    }

    function listState() {
        var scroller = listScroller();
        return { titles: chatRows().map(rowTitle), scroller: scroller, height: scroller ? scroller.scrollHeight : 0 };
    }

    // Whether the list was replaced by results. New or reordered chats do not count.
    function isFiltered(before, now, target) {
        if (!before.scroller) {
            return before.titles.some(function(title) {
                return title.toLowerCase().indexOf(target) === -1 && now.titles.indexOf(title) === -1;
            });
        }
        if (!now.scroller) return true;
        var row = chatRows()[0];
        return Math.abs(now.height - before.height) > row.getBoundingClientRect().height * 1.5;
    }

    // Waits until the list reflects the search and stops changing. Returns an error, or null.
    async function searchSettled(before, target, owned) {
        var start = Date.now(), since = start, last = null;
        while (true) {
            await pause(50);
            if (!owned()) return 'chat search changed during lookup';
            var now = Date.now(), state = listState(), current = JSON.stringify([state.titles, state.height]);
            if (current !== last) { last = current; since = now; }
            var quiet = now - since >= 1000, waited = now - start;
            var applied = isFiltered(before, state, target);
            // Rows that could all be results are trusted too, but only after a longer wait.
            var plausible = state.titles.every(function(title) { return title.toLowerCase().indexOf(target) !== -1; });
            if (quiet && state.titles.length && (applied ? waited >= 1500 : plausible && waited >= 3000)) return null;
            if (waited >= 4000) return quiet && (applied || plausible) ? null : 'chat search did not settle';
        }
    }

    // True when rendered rows cover the viewport, allowing for a section header between them.
    function viewportRendered(scroller) {
        var view = scroller.getBoundingClientRect();
        var rects = chatRows().map(function(row) { return row.getBoundingClientRect(); })
            .filter(function(r) { return r.height && r.bottom > view.top && r.top < view.top + scroller.clientHeight; })
            .sort(function(a, b) { return a.top - b.top; });
        if (!rects.length) return false;
        var edge = view.top, gap = rects[0].height * 1.5;
        for (var i = 0; i < rects.length; i++) {
            if (rects[i].top - edge > gap) return false;
            edge = Math.max(edge, rects[i].bottom);
        }
        return view.top + scroller.clientHeight - edge <= gap;
    }

    async function scrollList(scroller, top) {
        scroller.scrollTop = top;
        // A hidden window may not produce the frame that normally fires this event.
        scroller.dispatchEvent(new Event('scroll'));
        await pause(150);
        return waitFor(function() { return viewportRendered(scroller); }, 1500);
    }

    // The list only renders rows near the viewport, so walk all results before trusting a match.
    // confirm() returns the row if nothing changed since; call it right before clicking.
    async function findUniqueRow(target, owned, end) {
        var unloaded = { error: 'chat list did not finish loading' };
        while (true) {
            var scroller = listScroller();
            var height = scroller ? scroller.scrollHeight : 0;
            var found = {};
            if (scroller && !await scrollList(scroller, 0)) return unloaded;
            while (true) {
                if (!owned()) return { error: 'chat search changed during lookup' };
                matchingRows(target).forEach(function(row, index) {
                    // Position identifies a row that stays rendered across scroll steps.
                    var key = scroller ? Math.round(row.getBoundingClientRect().top -
                        scroller.getBoundingClientRect().top + scroller.scrollTop) : index;
                    found[key] = true;
                });
                if (Object.keys(found).length > 1) return { error: 'ambiguous chat name' };
                if (!scroller || scroller.scrollTop + scroller.clientHeight >= scroller.scrollHeight - 1) break;
                if (Date.now() >= end) return { error: 'too many search results to confirm a unique chat' };
                var next = scroller.scrollTop + Math.max(1, Math.floor(scroller.clientHeight * 0.8));
                if (!await scrollList(scroller, next)) return unloaded;
            }
            var offset = Object.keys(found)[0];
            if (offset !== undefined && scroller &&
                !await scrollList(scroller, Math.max(0, Number(offset) - scroller.clientHeight / 2))) return unloaded;
            var unchanged = function() {
                return listScroller() === scroller && (!scroller || scroller.scrollHeight === height);
            };
            if (unchanged()) {
                if (offset === undefined) return { error: 'exact chat not found' };
                return { confirm: function() {
                    var rows = matchingRows(target);
                    return rows.length === 1 && unchanged() && owned() ? rows[0] : null;
                } };
            }
            // Results arrived during the scan, so an earlier part may have changed.
            if (Date.now() >= end) return { error: 'chat list kept changing during lookup' };
        }
    }

    var AGENT = {
        app_status: function() {
            var composer = q('footer div[contenteditable="true"]') || q('[data-testid="conversation-compose-box-input"]');
            return {
                ready: !!composer,
                service: 'WA',
                title: document.title || 'WhatsApp'
            };
        },

        list_chats: function(args) {
            // Only the webhook watcher asks for this. Search results are not the chat list.
            if (args && args.report_search === true) {
                var hasText = searchHasText();
                if (hasText || performance.now() - lastSearch < RESULTS_LINGER) return { searching: true, box_has_text: hasText };
            }
            // Contact and member panels may use the same rows, so the watcher reads only the list.
            var rows = chatRows(args && args.report_search === true ? q('#pane-side') : null);
            var result = [];

            rows.forEach(function(r) {
                var nameEl = q('[data-testid="cell-frame-title"] span', r) || q('span[title]', r);
                var previewEl = q('[data-testid="last-msg-status"]', r) || q('span[data-testid="cell-frame-secondary-title"]', r);
                var badgeEl = q('span[data-testid="icon-unread-count"]', r) || q('[aria-label*="unread"]', r);

                var name = nameEl ? (nameEl.getAttribute('title') || nameEl.textContent || '').trim() : '';
                if (!name) return;

                var preview = previewEl ? previewEl.textContent.trim() : '';
                var unread = 0;
                if (badgeEl) {
                    var parsed = parseInt(badgeEl.textContent.trim(), 10);
                    if (!isNaN(parsed)) { unread = parsed; }
                }

                result.push({
                    name: name,
                    preview: preview,
                    unread: unread,
                    active: r.getAttribute('aria-selected') === 'true'
                });
            });

            return result;
        },

        open_chat: async function(args, deadline) {
            var name = String(args.name || '').trim();
            var target = name.toLowerCase();
            if (!target) return { opened: false, error: 'name required' };
            if (expired(deadline)) return { opened: false, error: 'chat lookup expired' };

            var search = searchBox();
            if (!search) return { opened: false, error: 'chat search unavailable, cannot confirm a unique chat' };
            if (!isEmpty(search)) return { opened: false, error: 'chat search is in use, clear it and retry' };

            var start = Date.now();
            var before = listState();
            var scroller = before.scroller;
            var top = scroller ? scroller.scrollTop : 0;
            var typed = '', settled = false;
            var earlierSearch = lastSearch;

            function owned() {
                var box = searchBox();
                return !!box && !!typed && rendered(box) === typed;
            }
            async function lookup() {
                if (!focusBox(search)) return { opened: false, error: 'cannot search chats' };
                if (expired(deadline)) return { opened: false, error: 'chat lookup expired' };
                var accepted = document.execCommand('insertText', false, name);
                // The box was empty, so this is our own text however it renders. Editors that
                // render in a microtask finish before any user input can arrive.
                await null;
                typed = rendered(search);
                if (!typed && await waitFor(function() { return !isEmpty(search); }, 1000) && rendered(search).replace(/\s+/g, ' ').trim() === name.replace(/\s+/g, ' ')) {
                    typed = rendered(search);
                }
                if (!accepted || !owned()) return { opened: false, error: 'cannot search chats' };
                var error = await searchSettled(before, target, owned);
                if (error) return { opened: false, error: error };
                settled = true;
                var match = await findUniqueRow(target, owned, Math.min(start + 9000, deadline));
                if (match.error) return { opened: false, error: match.error };

                if (expired(deadline)) return { opened: false, error: 'chat lookup expired' };
                var row = match.confirm();
                if (!row) return { opened: false, error: 'chat list changed during lookup' };
                var alreadyNamed = activeChat().toLowerCase() === target;
                row.click();
                // The open chat may be a namesake: its title proves nothing until the click takes effect.
                if (alreadyNamed) await pause(1000);
                var ready = await waitFor(function() {
                    return activeChat().toLowerCase() === target && composerBox();
                }, 3000);
                return ready ? { opened: true, name: activeChat() } :
                    { opened: false, error: 'active chat could not be confirmed' };
            }

            var result;
            try {
                result = await lookup();
            } catch (e) {
                result = { opened: false, error: e.message };
            }
            var results = listState();
            var filtered = JSON.stringify(results.titles);
            // Only results that were seen on screen can be seen to go away.
            var applied = settled && owned() && isFiltered(before, results, target);
            searchHasText();
            if (!await clearOwned(searchBox, owned)) {
                result.warning = 'chat search text could not be cleared';
            } else if (filtered !== JSON.stringify(before.titles)) {
                var ownSearch = lastSearch;
                var restored = await waitFor(function() {
                    var now = listState();
                    return JSON.stringify(now.titles) !== filtered && !(applied && isFiltered(before, now, target));
                }, 1000);
                // Our results are gone, so the webhook watcher need not wait for them. A search
                // the user made before or since still counts.
                if (applied && restored && lastSearch === ownSearch) lastSearch = earlierSearch;
            }
            if (scroller) {
                scroller.scrollTop = top;
                scroller.dispatchEvent(new Event('scroll'));
            }
            return result;
        },

        read_messages: function(args) {
            var limit = args.limit ?? 50;
            var size = args.max_media_size ?? 400;
            if (!Number.isInteger(limit) || limit < 1 || limit > 500 ||
                !Number.isInteger(size) || size < 1 || size > 1600) {
                throw new Error('Expected limit 1–500 and max_media_size 1–1600');
            }
            var includeMedia = !args || args.include_media !== false;
            var maxMediaSize = size;

            var msgEls = qa('div.message-in, div.message-out');
            var slice = msgEls.slice(-limit);

            var messages = slice.map(function(el) {
                var textEl = q('.selectable-text span', el) || q('.copyable-text', el);
                var timeEl = q('[data-testid="msg-meta"] span', el);
                var outgoing = el.classList.contains('message-out');

                var rawText = textEl ? textEl.textContent : '';
                var mediaInfo = extractMediaInfo(el, includeMedia, maxMediaSize);

                var displayText = rawText;
                if (!displayText && mediaInfo) {
                    if (mediaInfo.type === 'video') {
                        displayText = mediaInfo.duration ? '[Video: ' + mediaInfo.duration + ']' : '[Video]';
                    } else if (mediaInfo.type === 'image') {
                        displayText = '[Image]';
                    } else if (mediaInfo.type === 'audio') {
                        displayText = mediaInfo.duration ? '[Audio: ' + mediaInfo.duration + ']' : '[Audio]';
                    } else if (mediaInfo.type === 'sticker') {
                        displayText = '[Sticker]';
                    } else if (mediaInfo.type === 'document') {
                        displayText = mediaInfo.filename ? '[Document: ' + mediaInfo.filename + ']' : '[Document]';
                    }
                }

                if (mediaInfo && rawText) {
                    mediaInfo.caption = rawText;
                }

                return {
                    text: displayText,
                    time: timeEl ? timeEl.textContent : '',
                    outgoing: outgoing,
                    media: mediaInfo
                };
            });

            return {
                chat: { name: activeChat() },
                messages: messages
            };
        },

        conversation_summary: function(args) {
            var res = AGENT.read_messages(args);
            var msgs = res.messages || [];
            var incoming = 0;
            var outgoing = 0;
            msgs.forEach(function(m) {
                if (m.outgoing) { outgoing++; } else { incoming++; }
            });
            var last = msgs.length > 0 ? msgs[msgs.length - 1] : null;

            return {
                chat: res.chat,
                total: msgs.length,
                incoming_count: incoming,
                outgoing_count: outgoing,
                last_message: last,
                should_reply: last ? !last.outgoing : false,
                messages: msgs
            };
        },

        send_message: async function(args, deadline) {
            if (expired(deadline)) return { ok: false, error: 'send request expired' };
            var text = args.text;
            if (typeof text !== 'string' || !text.trim()) return { ok: false, error: 'text required' };
            var target = String(args.chat ?? activeChat()).trim().toLowerCase();
            var composer = composerBox();
            function unchanged() {
                return target && activeChat().toLowerCase() === target && composerBox() === composer;
            }
            function content() {
                return (composer.innerText || composer.textContent || '').replace(/\r\n/g, '\n').trim();
            }
            function empty() {
                return !content() && !composer.querySelector('img');
            }
            function showsText() {
                var wanted = text.replace(/\r\n/g, '\n').trim();
                if (!composer.querySelector('img')) return content() === wanted;
                var shown = composedText(composer);
                return shown !== null && shown.trim() === wanted.replace(/\u00a0/g, ' ');
            }
            if (!composer || !unchanged()) return { ok: false, error: 'active chat not confirmed' };
            if (!empty()) return { ok: false, error: 'existing draft' };
            if (!focusBox(composer) || !unchanged()) return { ok: false, error: 'cannot insert text' };
            if (expired(deadline)) return { ok: false, error: 'send request expired' };
            var accepted = document.execCommand('insertText', false, text);
            var inserted = isEmpty(composer) ? null : composer.innerHTML;
            function plain(value) {
                return value.replace(/\u00a0/g, ' ').replace(/\s*\n\s*/g, '\n').trim();
            }
            // Only for failures before the send click. Anything but our own text stays.
            async function discard(error) {
                var cleared = await clearOwned(composerBox, function() {
                    return unchanged() && (composer.innerHTML === inserted ||
                        showsText() || (!composer.querySelector('img') && plain(content()) === plain(text)));
                });
                return { ok: false, error: cleared && unchanged() ? error : error + '; inserted text may remain as a draft' };
            }
            if (!accepted) return discard('cannot insert text');
            var button;
            await waitFor(function() {
                button = q('button[data-testid="send"], [data-icon="send"], [data-testid="send"], button[aria-label="Send"], button[aria-label="Kirim"]', composer.closest('footer') || composer.parentElement);
                return button || !unchanged();
            }, 1000);
            if (!button || !unchanged() || !showsText()) {
                return discard('chat or draft changed, or send button unavailable');
            }
            if (expired(deadline)) return discard('send request expired');
            (button.closest('button') || button).click();
            if (!await waitFor(function() { return unchanged() && empty(); }, 2000)) {
                return { ok: false, error: 'submission unconfirmed, check chat before retrying' };
            }
            return { ok: true, status: 'submitted', chat: activeChat() };
        },

        export_chat: function(args) {
            return AGENT.read_messages(args);
        }
    };

    window.wadeskAgent = {
        exportVisible: function() {
            var data = AGENT.read_messages({ limit: 500, include_media: false });
            if (!data.chat.name || !data.messages.length) {
                alert('Buka percakapan yang memiliki pesan terlebih dahulu.');
                return;
            }
            if (!confirm('Ekspor ' + data.messages.length + ' pesan yang saat ini dimuat? Media dan pesan yang belum dimuat tidak disertakan.')) return;
            var blob = new Blob([JSON.stringify(data, null, 2)], { type: 'application/json' });
            var url = URL.createObjectURL(blob);
            var link = document.createElement('a');
            link.href = url;
            link.download = 'wadesk-chat.json';
            document.body.appendChild(link);
            link.click();
            link.remove();
            setTimeout(function() { URL.revokeObjectURL(url); }, 60000);
        },
        call: async function(id, fn, argsJson, deadline) {
            var args = {};
            try { args = JSON.parse(argsJson); } catch(e) {}
            var handler = AGENT[fn];
            var result = null;
            if (typeof handler === 'function') {
                try {
                    result = await handler(args, deadline);
                } catch(err) {
                    result = { error: err.message };
                }
            } else {
                result = { error: 'unknown agent method: ' + fn };
            }

            var resPayload = {
                type: 'agent_reply',
                id: id,
                result: result
            };

            if (window.chrome && window.chrome.webview && window.chrome.webview.postMessage) {
                window.chrome.webview.postMessage(resPayload);
            }
        }
    };
})();
