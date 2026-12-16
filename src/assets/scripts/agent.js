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

    function chatRows() {
        var rows = qa('[data-testid="cell-frame-container"]');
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

    var AGENT = {
        app_status: function() {
            var composer = q('footer div[contenteditable="true"]') || q('[data-testid="conversation-compose-box-input"]');
            return {
                ready: !!composer,
                service: 'WA',
                title: document.title || 'WhatsApp'
            };
        },

        list_chats: function() {
            var rows = chatRows();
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

        open_chat: async function(args) {
            var target = String(args.name || '').trim().toLowerCase();
            if (!target) return { opened: false, error: 'name required' };

            function matches() {
                return chatRows().filter(function(row) {
                    var el = q('[data-testid="cell-frame-title"] span', row) || q('span[title]', row);
                    return titleOf(el).toLowerCase() === target;
                });
            }
            var rows = matches();
            if (!rows.length) {
                var search = q('[data-testid="chat-list-search"] [contenteditable="true"]') ||
                    q('div[contenteditable="true"][data-tab="3"]');
                if (search && !search.textContent.trim()) {
                    search.focus();
                    if (document.execCommand('insertText', false, args.name)) {
                        await waitFor(function() { return matches().length > 0; }, 2500);
                        rows = matches();
                    }
                }
            }
            if (rows.length !== 1) {
                return { opened: false, error: rows.length ? 'ambiguous chat name' : 'exact chat not found' };
            }
            rows[0].click();
            var ready = await waitFor(function() {
                return activeChat().toLowerCase() === target && composerBox();
            }, 3000);
            return ready ? { opened: true, name: activeChat() } :
                { opened: false, error: 'active chat could not be confirmed' };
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

        send_message: async function(args) {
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
            if (!composer || !unchanged()) return { ok: false, error: 'active chat not confirmed' };
            if (content() || composer.querySelector('img')) return { ok: false, error: 'existing draft' };
            composer.focus();
            if (!unchanged() || !document.execCommand('insertText', false, text)) {
                return { ok: false, error: 'cannot insert text' };
            }
            var button;
            await waitFor(function() {
                button = q('button[data-testid="send"], [data-icon="send"], [data-testid="send"], button[aria-label="Send"], button[aria-label="Kirim"]', composer.closest('footer') || composer.parentElement);
                return button || !unchanged();
            }, 1000);
            if (!button || !unchanged() || content() !== text.replace(/\r\n/g, '\n').trim()) {
                return { ok: false, error: 'chat or draft changed, or send button unavailable' };
            }
            (button.closest('button') || button).click();
            if (!await waitFor(function() { return unchanged() && !content(); }, 2000)) {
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
        call: async function(id, fn, argsJson) {
            var args = {};
            try { args = JSON.parse(argsJson); } catch(e) {}
            var handler = AGENT[fn];
            var result = null;
            if (typeof handler === 'function') {
                try {
                    result = await handler(args);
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
