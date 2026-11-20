// Native Zoom view. Pixels are fresh decoder/camera snapshots, never DOM fixtures.
(() => {
  let state = { participants: [] }, page = 0, gallery = false, key;
  const bar = document.getElementById('speaker-bar-container');
  const active = document.querySelector('.speaker-active-container__video-frame');
  if (!bar || !active) return;
  const controls = document.createElement('div');
  controls.style.height = '32px';
  const control = (text, action, role) => {
    const button = document.createElement('button'); button.textContent = text;
    button.setAttribute('aria-label', text); if (role) button.setAttribute('role', role);
    button.style.width = '144px'; button.style.height = '30px';
    button.addEventListener('click', action); controls.appendChild(button); return button;
  };
  const speaker = control('Speaker View', () => { gallery = false; page = 0; render(); }, 'menuitemradio');
  const grid = control('Gallery View', () => { gallery = true; page = 0; render(); }, 'menuitemradio');
  const previous = control('Previous participants', () => { if (page>0) { page--; render(); } });
  const next = control('Next participants', () => { page++; render(); });
  bar.parentNode.insertBefore(controls, bar);
  const text = (node, value) => { if (node.textContent !== value) node.textContent = value; };
  function tile(person, section) {
    section.setAttribute('data-user-id', String(person.id || ('user-' + person.nodeId)));
    section.setAttribute('data-video-on', String(person.videoOn !== false));
    let img = section.querySelector('img');
    if (!img) {
      img = document.createElement('img'); img.style.width = '240px'; img.style.height = '135px';
      img.style.position = 'absolute'; img.style.left = '0px'; img.style.top = '0px';
      img.style.display = 'none'; section.appendChild(img);
    }
    const id = String(person.nodeId || '');
    if (img.getAttribute('data-zoom-video-id') !== id || person.videoOn === false) {
      img.removeAttribute('src'); img.removeAttribute('data-frame-at'); img.removeAttribute('data-frame-current'); img.style.display = 'none';
    }
    if (person.videoOn === false) img.removeAttribute('data-zoom-video-id');
    else img.setAttribute('data-zoom-video-id', id);
    let label = section.querySelector('.video-avatar__avatar-footer');
    if (!label) { label = document.createElement('div'); label.className = 'video-avatar__avatar-footer';
      label.appendChild(document.createElement('span')); section.appendChild(label); }
    label.style.position = 'absolute'; label.style.top = '135px'; label.style.left = '0px';
    label.style.height = '24px'; label.style.width = '240px'; label.style.backgroundColor = '#202838';
    label.style.color = '#ffffff';
    text(label.querySelector('span'), (person.isSelf && globalThis.__customSelfDisplayName) || person.name || 'Participant');
    let status = section.querySelector('[data-video-status]');
    if (!status) { status = document.createElement('div'); status.setAttribute('data-video-status','true');
      status.style.position='absolute'; status.style.top='55px'; status.style.left='15px';
      status.style.color='#ffffff'; section.insertBefore(status, img); }
    text(status, person.videoOn === false ? 'Camera off' : 'Video unavailable');
  }
  function render() {
    const cols = Math.max(1, Math.min(3, Math.floor(innerWidth / 244)));
    const rows = gallery ? Math.max(1, Math.min(3, Math.floor((innerHeight-100)/163))) : 1;
    const size = cols*rows;
    page = Math.max(0, Math.min(page, Math.ceil(state.participants.length/size)-1));
    const people = state.participants.slice(page*size,(page+1)*size);
    speaker.setAttribute('aria-checked',String(!gallery)); grid.setAttribute('aria-checked',String(gallery));
    previous.disabled = page===0; next.disabled = (page+1)*size >= state.participants.length;
    const newKey = JSON.stringify([people.map(p=>[p.id,p.nodeId]),cols,rows]);
    if (newKey!==key) {
      key=newKey; bar.innerHTML=''; bar.style.position='relative';
      bar.style.width=cols*244+'px'; bar.style.height=Math.ceil(people.length/cols)*163+'px';
      for (let i=0;i<people.length;i++) {
        const section=document.createElement('section'); section.className='speaker-bar-container__video-frame';
        section.style.position='absolute'; section.style.left=(i%cols)*244+'px';
        section.style.top=Math.floor(i/cols)*163+'px'; section.style.width='240px'; section.style.height='159px';
        section.style.backgroundColor='#303848'; bar.appendChild(section);
      }
    }
    const sections=bar.querySelectorAll('section');
    for(let i=0;i<people.length;i++) tile(people[i],sections[i]);
    const speaking=state.participants.find(p=>p.id===state.activeSpeaker?.id);
    active.style.display = gallery || !speaking ? 'none' : 'block';
    active.style.position='relative'; active.style.width='240px'; active.style.height='159px';
    active.style.backgroundColor='#303848';
    if (speaking) tile(speaking,active);
    else { active.setAttribute('data-user-id',''); const label=active.querySelector('.video-avatar__avatar-footer span'); if(label) text(label,''); }
  }
  globalThis.__syncZoomVideoDom = next => { state=next; render(); };
  addEventListener('resize',render);
})();
