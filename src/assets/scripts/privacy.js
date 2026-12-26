// Privacy blur mode, Media blur, and Auto-Lock for WhatsApp Web
(function () {
    var CSS = `
        /* Message Text & Chat Content Privacy Blur */
        html[data-wadesk-privacy="on"] [data-testid="cell-frame-secondary-title"],
        html[data-wadesk-privacy="on"] [data-testid="last-msg-status"],
        html[data-wadesk-privacy="on"] .message-in .selectable-text,
        html[data-wadesk-privacy="on"] .message-out .selectable-text,
        html[data-wadesk-privacy="on"] [data-testid="msg-container"] .selectable-text,
        html[data-wadesk-privacy="on"] div[data-testid="conversation-panel-messages"] .copyable-text:not([data-testid="cell-frame-title"]) {
            filter: blur(6px) !important;
            transition: filter 0.2s ease !important;
            user-select: none !important;
        }

        html[data-wadesk-privacy="on"][data-wadesk-reveal="hover"] [data-testid="cell-frame-secondary-title"]:hover,
        html[data-wadesk-privacy="on"][data-wadesk-reveal="hover"] [data-testid="last-msg-status"]:hover,
        html[data-wadesk-privacy="on"][data-wadesk-reveal="hover"] .message-in:hover .selectable-text,
        html[data-wadesk-privacy="on"][data-wadesk-reveal="hover"] .message-out:hover .selectable-text,
        html[data-wadesk-privacy="on"][data-wadesk-reveal="hover"] [data-testid="msg-container"]:hover .selectable-text,
        html[data-wadesk-privacy="on"][data-wadesk-reveal="hover"] div[data-testid="conversation-panel-messages"] .copyable-text:hover {
            filter: none !important;
            user-select: text !important;
        }

        /* Media Blur (Hover-to-Reveal) */
        html[data-wadesk-media-blur="on"] :is(.message-in, .message-out, [data-testid="msg-container"]) img:not(.emoji, .wa-emoji):not([alt*="avatar"]):not([src*="avatar"]):not([data-testid="avatar"]),
        html[data-wadesk-media-blur="on"] video,
        html[data-wadesk-media-blur="on"] [data-testid="image-thumb"],
        html[data-wadesk-media-blur="on"] [data-testid="video-thumb"],
        html[data-wadesk-media-blur="on"] [data-testid="audio-player"] {
            filter: blur(14px) !important;
            transition: filter 0.25s ease !important;
        }

        html[data-wadesk-media-blur="on"] :is(.message-in, .message-out, [data-testid="msg-container"]) img:not(.emoji, .wa-emoji):not([alt*="avatar"]):not([src*="avatar"]):not([data-testid="avatar"]):hover,
        html[data-wadesk-media-blur="on"] video:hover,
        html[data-wadesk-media-blur="on"] [data-testid="image-thumb"]:hover,
        html[data-wadesk-media-blur="on"] [data-testid="video-thumb"]:hover,
        html[data-wadesk-media-blur="on"] [data-testid="audio-player"]:hover {
            filter: none !important;
        }
    `;

    function init() {
        var html = document.documentElement;
        var style = document.createElement('style');
        style.id = 'wadesk-privacy';
        style.textContent = CSS;
        html.appendChild(style);

        // State tracking
        var manualPrivacyActive = false;
        var autoBlurTimer = null;
        var autoBlurEnabled = false;
        var autoBlurSeconds = 30;

        function apply(on, reveal) {
            if (on) {
                html.setAttribute('data-wadesk-privacy', 'on');
            } else {
                html.removeAttribute('data-wadesk-privacy');
            }
            html.setAttribute('data-wadesk-reveal', reveal === 'hover' ? 'hover' : 'hard');
        }

        window.wadeskPrivacyApply = apply;

        function resetAutoBlurTimer() {
            if (autoBlurTimer) {
                clearTimeout(autoBlurTimer);
                autoBlurTimer = null;
            }
        }

        var focused = document.hasFocus();
        var automatic = false;

        function render() {
            apply(manualPrivacyActive || automatic, focused && !automatic ? 'hover' : 'hard');
        }

        function armTimer() {
            resetAutoBlurTimer();
            if (!autoBlurEnabled || automatic) return;
            autoBlurTimer = setTimeout(function() {
                automatic = true;
                render();
            }, autoBlurSeconds * 1000);
        }

        function activity() {
            if (!focused || !autoBlurEnabled) return;
            if (automatic) {
                automatic = false;
                render();
            }
            armTimer();
        }

        function handleBlur() {
            if (focused) armTimer();
            focused = false;
            render();
        }

        function handleFocus() {
            focused = true;
            automatic = false;
            render();
            armTimer();
        }

        window.addEventListener('blur', handleBlur);
        window.addEventListener('focus', handleFocus);
        ['pointermove','pointerdown','keydown','wheel'].forEach(function(type) {
            window.addEventListener(type, activity, {passive:true, capture:true});
        });
        window.wadeskOnWindowBlur = handleBlur;
        window.wadeskOnWindowFocus = handleFocus;
        window.wadeskSetAutoBlur = function (enabled, secs) {
            var changed = autoBlurEnabled !== !!enabled || autoBlurSeconds !== secs;
            autoBlurEnabled = !!enabled;
            if (secs > 0) autoBlurSeconds = secs;
            if (!autoBlurEnabled) automatic = false;
            render();
            if (changed) armTimer();
        };

        window.wadeskSetMediaBlur = function (enabled) {
            if (enabled) {
                html.setAttribute('data-wadesk-media-blur', 'on');
            } else {
                html.removeAttribute('data-wadesk-media-blur');
            }
        };

        window.wadeskPrivacy = {
            toggle: function () {
                manualPrivacyActive = !manualPrivacyActive;
                render();
                if (window.chrome && window.chrome.webview && window.chrome.webview.postMessage) {
                    window.chrome.webview.postMessage({ type: 'privacy_toggle', enabled: manualPrivacyActive });
                }
                return manualPrivacyActive;
            },
            set: function (on) {
                manualPrivacyActive = !!on;
                render();
            }
        };

        // Pintasan keyboard Ctrl + Shift + P atau Ctrl + Shift + B untuk toggle privacy blur
        document.addEventListener('keydown', function (ev) {
            if (!ev.ctrlKey || !ev.shiftKey) { return; }
            if (ev.key !== 'P' && ev.key !== 'p' && ev.key !== 'B' && ev.key !== 'b') { return; }
            ev.preventDefault();
            ev.stopPropagation();
            if (!ev.repeat) { window.wadeskPrivacy.toggle(); }
        }, true);
        if (window === window.top && window.chrome && window.chrome.webview) {
            window.chrome.webview.postMessage({type:'ui_ready'});
        }
    }

    if (document.readyState === 'loading') {
        document.addEventListener('DOMContentLoaded', init);
    } else {
        init();
    }
})();
