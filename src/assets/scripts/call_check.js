// Only run on demand from the tray. Never request access or enumerate devices.
(async function () {
    const id = 'wadesk-call-check';
    if (document.getElementById(id)) return;
    const dialog = document.createElement('dialog');
    dialog.id = id;
    dialog.setAttribute('aria-labelledby', id + '-title');
    dialog.style.cssText = 'margin:auto;box-sizing:border-box;width:min(404px,94vw);max-height:90vh;overflow:auto;padding:22px;border:1px solid #41525d;border-radius:12px;background:#202c33;color:#e9edef;font:14px/1.5 "Segoe UI",sans-serif;box-shadow:0 10px 42px #0006';
    const title = document.createElement('h2');
    title.id = id + '-title';
    title.textContent = 'Cek Panggilan';
    title.style.cssText = 'font-size:18px;font-weight:600;margin:0 0 12px';
    const report = document.createElement('div');
    report.style.whiteSpace = 'pre-line';
    report.setAttribute('aria-live', 'polite');
    report.textContent = 'Memeriksa dukungan panggilan…';
    const hint = document.createElement('p');
    hint.style.cssText = 'color:#bbcbd4;margin:14px 0';
    const close = document.createElement('button');
    close.textContent = 'Tutup';
    close.style.cssText = 'display:block;margin-left:auto;border:0;border-radius:7px;padding:8px 18px;background:#00a884;color:#071f1b;font-weight:600;cursor:pointer';
    close.onclick = () => dialog.close();
    dialog.onclose = () => dialog.remove();
    dialog.append(title, report, hint, close);
    document.body.append(dialog);
    dialog.showModal();

    if (location.origin !== 'https://web.whatsapp.com') {
        report.textContent = 'Tunggu sampai WhatsApp Web selesai dimuat, lalu coba lagi.';
        return;
    }
    async function permission(name) {
        try {
            const { state } = await navigator.permissions.query({ name });
            return { granted: 'Diizinkan', prompt: 'Akan diminta saat digunakan', denied: 'Diblokir' }[state] || 'Tidak diketahui';
        } catch {
            return 'Tidak diketahui';
        }
    }
    const [mic, camera] = await Promise.all([permission('microphone'), permission('camera')]);
    const rtc = typeof window.RTCPeerConnection === 'function';
    const media = window.isSecureContext && typeof navigator.mediaDevices?.getUserMedia === 'function';
    const version = navigator.userAgent.match(/Edg\/(\d+)/)?.[1];
    report.textContent = [
        'Microsoft Edge WebView2 ' + (version || ''),
        'WebRTC: ' + (rtc ? 'Tersedia' : 'Tidak tersedia'),
        'Akses media: ' + (media ? 'Didukung' : 'Tidak didukung'),
        'Izin mikrofon: ' + mic,
        'Izin kamera: ' + camera
    ].join('\n');
    if (!rtc || !media) {
        hint.textContent = 'Perbarui Microsoft Edge WebView2 Runtime, lalu buka kembali WaDesk.';
    } else if ([mic, camera].includes('Diblokir')) {
        hint.textContent = 'Periksa izin situs dan pengaturan Privasi & keamanan Windows. Panggilan suara hanya membutuhkan mikrofon.';
    } else {
        hint.textContent = 'Buka chat pribadi dan pilih ikon telepon. Jika WhatsApp masih meminta aplikasi Windows, pilih “Buka WhatsApp Web di Browser” dari tray.';
    }
    hint.textContent += ' Pemeriksaan ini tidak menyalakan mikrofon atau kamera.';
})();
