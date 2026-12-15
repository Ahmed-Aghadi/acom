    let renderedOverviewProject;
    function renderOverviewPanels() {
      renderedOverviewProject = state.selectedProject;
      renderStats(); renderAttention(); renderAgents(); renderLocks(); renderActivity();
    }
    function render() {
      renderProject(); renderUsage();
      if (detailStart) renderAgentStart();
      if (renderedOverviewProject !== state.selectedProject || $('#page-overview').classList.contains('active')) renderOverviewPanels();
      renderThreads(); renderRestartResume(); storageView.render(); updatePaging(); syncHistoryPanels(); syncProjectDataPanel();
    }
    let projectDataPanel=null;
    function syncProjectDataPanel() {
      if(!window.acomProjectData?.mount)return;
      const project=state.selectedProject,projectInfo=state.projects.find(item=>item.id===project)||null;
      const context={request:api,project,projectInfo,setText,beforeExport:flushProjectDrafts,readReceipt:(path,current)=>record(path,undefined,current),
        current:()=>project===state.selectedProject&&$('#page-storage').classList.contains('active'),
        onChanged:()=>{storageView.invalidate();return refresh();}};
      if(!projectDataPanel)projectDataPanel=window.acomProjectData.mount($('#project-data-host'),context);
      else projectDataPanel.updateContext(context);
    }
    const historyPanels=new Map();
    function syncHistoryPanels() {
      if(!window.acomCharts?.createPanel)return;
      for(const [hostId,agent] of [['overview-history-host',null],['agent-history-host',selectedAgent]]) {
        const host=document.getElementById(hostId),project=state.selectedProject,request=agentRequest;
        const context={request:api,project,agent,standalone:true,projects:state.projects.map(({id,name,imported_at})=>({id,name,imported_at})),
          current:()=>project===state.selectedProject&&(hostId==='overview-history-host'?$('#page-usage').classList.contains('active'):agent!=null&&agent===selectedAgent&&request===agentRequest&&$('#agent-dialog').open&&!$('#agent-section-usage').hidden),
          loadProjects:state.pages.projects?.has_more?async()=>{await loadCollection('projects',true);syncHistoryPanels();}:undefined};
        if(!historyPanels.has(hostId))historyPanels.set(hostId,window.acomCharts.createPanel(host,context));
        else historyPanels.get(hostId).updateContext(context);
        historyPanels.get(hostId).refresh();
      }
    }

    function setSelectedProject(project) {
      if (state.selectedProject !== project) {
        state.agentCounts=null; state.resourceCounts=null; foldedGroups.clear();
        // A hidden page might not load again until after a round trip to this project.
        // Invalidate its revision together with the items, including any outstanding request.
        for (const key of ['agents','agentBrowser','threads','locks','global-locks','activity']) {
          state[key] = [];
          delete state.pages[key];
        }
        pinnedStat=null; showStat(null);
        if (allAgentPages) stopLoadingAgents();
        setAgentsCollapsed(false);
        if (state.startupHold?.active) state.startupHold.project_held = null;
        storageView.select(project); state.configLoading = null;
        deferredContent.clear();deferredRemovals.clear();
        getSelection()?.removeAllRanges();
        clearContent($('#activity'));
        resetBackups();selectedAgent=null;agentRequest++;
        if ($('#agent-dialog').open) $('#agent-dialog').close('cancel');
        if ($('#record-dialog').open) $('#record-dialog').close('cancel');
        if ($('#global-lock-dialog').open) $('#global-lock-dialog').close('cancel');
        state.selectedProject = project;
        messageSearch.reset();
        resetThreadFilters();
      }
    }

    let pinnedStat=null;
    function positionStat(stat) {
      if (stat) stat.style.setProperty('--stat-room',(document.documentElement.clientWidth-stat.getBoundingClientRect().left-8)+'px');
    }
    function showStat(current) {
      positionStat(current);
      for (const stat of $('#workspace-stats').children) stat.open=stat===current;
    }
    window.addEventListener('resize',()=>positionStat($('#workspace-stats details[open]')));
    document.addEventListener('pointerdown',event=>{
      if (!event.target.closest('#workspace-stats .stat')) { pinnedStat=null; showStat(null); }
    });
    document.addEventListener('keydown',event=>{
      const open=$('#workspace-stats details[open]');
      if (event.key==='Escape' && open && !event.defaultPrevented && !document.querySelector('dialog[open]')) {
        pinnedStat=null; showStat(null);
        if (open.contains(document.activeElement)) $('summary',open).focus();
      }
    });
    function renderStats() {
      const project = state.projects.find(p => p.id === state.selectedProject) || state.project;
      const total = state.agentCounts?.all ?? project?.agents ?? null;
      const active = state.agentCounts?.active ?? project?.active;
      const attention = state.agentCounts?.attention;
      const locks = state.resourceCounts?.locks;
      const number = value => value == null ? '—' : fmt(value);
      const metrics = [
        ['Active agents',active,total,total == null ? 'Checking project totals' : `${fmt(total)} agents in this project. Active includes working and idle agents.`],
        ['Needs attention',attention,total,'Agents paused, crashed, stopping or queued to start, out of all project agents.'],
        ['Unread messages',project?.unread,undefined,'Unread messages in threads you belong to.'],
        ['Project locks held',locks?.held,locks?.total ?? null,locks?.total == null ? 'Checking project locks' : `${fmt(locks.total)} project lock${locks.total===1?'':'s'}. Includes disabled locks.`],
      ];
      const root = $('#workspace-stats');
      if (!root.children.length) {
        const symbols = ['agents','warning','chat','lock'];
        root.innerHTML = metrics.map(([label],index)=>`<details class="stat${index===1?' attention':''}"><summary>${svgIcon(symbols[index])}<span class="stat-label">${label}</span><span class="stat-value"></span></summary><div class="stat-note"></div></details>`).join('');
        for (const stat of root.children) {
          stat.addEventListener('pointerenter',event=>{
            if (event.pointerType==='mouse' && !pinnedStat && !hasSelectedText(root)) showStat(stat);
          });
          stat.addEventListener('pointerleave',()=>{
            if (!pinnedStat && !hasSelectedText(stat)) stat.open=false;
          });
          $('summary',stat).addEventListener('click',event=>{
            event.preventDefault();
            pinnedStat = pinnedStat===stat ? null : stat;
            showStat(pinnedStat);
          });
        }
      }
      metrics.forEach(([,count,denominator,note],index)=>{
        root.children[index].classList.toggle('has-value', count > 0);
        const suffix = denominator === undefined ? '' : `<span class="stat-total">/${esc(number(denominator))}</span>`;
        setHTML($('.stat-value',root.children[index]),esc(number(count))+suffix);
        setText($('.stat-note',root.children[index]),note);
      });
    }
    function renderAttention() {
      const total = state.agentCounts?.all, count = state.agentCounts?.attention;
      const attention = $('#overview-attention'), review = $('#review-attention');
      const status = count == null || total == null ? 'loading' : count > 0 ? 'review' : 'clear';
      attention.dataset.state = status;
      setHTML($('#attention-icon'),svgIcon(status === 'review' ? 'warning' : status === 'clear' ? 'check' : 'agents'));
      setText($('#attention-title'),status === 'loading' ? 'Checking agent state…' : count > 0
        ? `${fmt(count)} ${count === 1 ? 'agent needs' : 'agents need'} review`
        : total === 0 ? 'No agents launched yet' : 'No agents need review');
      const {crashed, paused} = state.agentCounts || {};
      const breakdown = [];
      if (crashed) breakdown.push(`${fmt(crashed)} crashed`);
      if (paused) breakdown.push(`${fmt(paused)} paused`);
      const other = count - crashed - paused;
      if (other > 0) breakdown.push(`${fmt(other)} stopping or queued`);
      const description = !count ? (total === 0 ? 'Launch an agent to begin work in this project.' : '')
        : Number.isFinite(other) && other >= 0 ? breakdown.join(' · ') : 'Check the agents waiting for review.';
      const note = $('#attention-description');
      setText(note, description + (count && state.agentSearch ? ' · Your current search still applies.' : ''));
      note.hidden = !description;
      review.hidden = status !== 'review';
    }
    $('#review-attention').addEventListener('click',()=>{
      setAgentsCollapsed(false);
      void selectAgentCategory('attention');
      $('#agent-search').focus();
    });
    function syncLaunchHold() {
      const target = $('#launch-project-select');
      const held = state.startupHold?.project_held && target.value === state.selectedProject;
      const warning = $('#launch-hold-warning');
      warning.hidden = !held;
      target.setCustomValidity(held ? warning.textContent : '');
    }
    function renderStartupHold() {
      if ($('#launch-dialog').open) syncLaunchHold();
      const held = state.startupHold?.project_held;
      $('#startup-hold').hidden = !state.startupHold?.active;
      setText($('#startup-hold-status'), !state.selectedProject ? 'New projects start on hold.' : held == null ? 'Checking project…' :
        held ? 'Agent turns are on hold in this project.' : 'Starts are allowed in this project. New projects start on hold.');
      $('#release-project-hold').hidden = !held;
      $('#release-project-hold').disabled = $('#release-global-hold').disabled = releasingHold;
    }

    function renderRestartResume() {
      renderStartupHold();
      const project = state.project?.id === state.selectedProject ? state.project : null;
      for (const [button, counter, value, scoped] of [
        ['pause-all','pause-all-count',state.pauseEligible,false],
        ['resume-all','resume-all-count',state.resumeEligible,false],
        ['resume-restart','restart-paused-count',state.restartPaused,false],
        ['pause-project','pause-project-count',state.projectActions?.pause_eligible,true],
        ['resume-project','resume-project-count',state.projectActions?.resume_eligible,true],
        ['resume-project-restart','restart-project-count',state.projectActions?.restart_paused,true],
      ]) {
        const known = Number.isInteger(value) && value >= 0 && (!scoped || !!project || (state.selectedProject == null && state.overviewRevision != null));
        setText($(`#${counter}`), `(${known ? fmt(value) : 'checking'}${scoped ? '' : ' · all projects'})`);
        const node = $(`#${button}`);
        node.disabled = !!bulkAction || !known || !value || (scoped && !project);
        if (button === 'resume-project-restart') node.hidden = known && value === 0;
        if (scoped && button !== 'pause-project' && state.startupHold?.project_held) {
          node.disabled = true; node.title = 'Allow starts in this project first.';
        } else if (scoped) node.title = project ? `Project “${project.name}” (#${project.id}) only` : 'Select a project';
      }
    }

    $('#overview-progress').addEventListener('click', () => $('[data-page="storage"]').click());
    function renderProject() {
      const p = state.project;
      const compacting = !!p && p.id === state.compactingProject;
      $('#overview-compaction').hidden = !compacting;
      $('#overview-progress').hidden = !state.compactionBackground;
      $('#page-overview').classList.toggle('compacting', compacting);
      if (compacting) $('[data-open="launch-dialog"]').disabled = true;
      if (p && !state.projects.some(project => project.id === p.id)) state.projects = [...state.projects, p];
      setHTML($('#project-select'), state.projects.length ? projectOptions(state.selectedProject) : '<option>No projects yet</option>');
      $('#project-select').disabled = state.saving || !state.projects.length;
      setText($('#project-path'), p?.path || (p?.truncated ? 'Loading project details…' : 'Add a project folder to get started'));
      $('[data-copy-target="project-path"]').disabled = !p?.path;
      setText($('#workspace-project'), p?.name || (p ? `Project #${p.id}` : 'Workspace'));
      $('#workspace-project').title = p?.path || '';
      setText($('#project-url'), state.url || '');
      $('#remove-project').disabled = compacting || state.saving || !p || p.truncated || pendingProjectRemovals.has(p.id) || (p.agents ?? state.pages.agents?.total ?? state.agents.length) > 0;
      $('#remove-project').title = state.agents.length ? 'Projects with agents cannot be removed' : 'Remove project registration';
      const unread = state.unreadTotal ?? state.projects.reduce((n, p) => n + (p.unread || 0), 0);
      $('#unread-total').hidden = !unread;
      setText($('#unread-total'), `${fmt(unread)} unread`);
      $('#project-unread').hidden = !p?.unread;
      setText($('#project-unread'), p?.unread ? `${fmt(p.unread)} unread` : '');
      $('#dock-thread-unread').hidden = !p?.unread;
      setText($('#dock-thread-unread'), p?.unread ? fmt(p.unread) : '');
      $('#dock-thread-unread').setAttribute('aria-label', p?.unread ? `${fmt(p.unread)} unread` : '');
      document.title = `${unread ? `(${unread}) ` : ''}${p ? `${p.name || `Project #${p.id}`} · acom` : 'acom'}`;
      const url = new URL(location.href);
      if (p) url.searchParams.set('project', p.id); else url.searchParams.delete('project');
      if (url.href !== location.href) history.replaceState(null, '', url);
      setText($('#config-applied'), appliedConfigText());
    }
    function projectOptions(selected) {
      const names = new Set(), duplicates = new Set();
      for (const p of state.projects) { if (names.has(p.name)) duplicates.add(p.name); else names.add(p.name); }
      return state.projects.map(p => `<option value="${esc(p.id)}" title="${esc(p.path)}" ${p.id === selected ? 'selected' : ''}>${esc(p.name || `Project #${p.id}`)}${duplicates.has(p.name) ? ` · #${esc(p.id)}` : ''}${p.unread && p.id !== selected ? ` · ${fmt(p.unread)} unread` : ''}</option>`).join('');
    }
    function renderUsage() {
      const root = $('#usage');
      const usages = state.limits?.usage || [];
      const limits = state.limits?.limits?.usage || {};
      const windows = [
        {provider:'claude',win:'five_hour',label:'Claude · 5-hour'},
        {provider:'claude',win:'seven_day',label:'Claude · Weekly'},
        {provider:'claude',win:'seven_day_fable',label:'Claude · Fable weekly'},
        {provider:'codex',win:null,label:'Codex'},
      ];
      setHTML(root, windows.map(({provider,win,label}) => {
        const now = Date.now() / 1000;
        const readings = usages.filter(u => u.provider === provider && (!win || u.win === win));
        const known = readings.length > 0;
        const value = known ? Math.max(...readings.map(u => Number(u.used_pct))) : 0;
        const lim = usageLimit(limits, provider, win);
        const kind = value >= 100 || lim.hard != null && value >= lim.hard ? 'hard' : lim.soft != null && value >= lim.soft ? 'warn' : '';
        const marks = [['soft', lim.soft], ['hard', lim.hard]].filter(([,n]) => n != null).map(([kind,n]) => `<span class="mark ${kind}" title="${kind} ${esc(n)}%" style="left:${Math.max(0, Math.min(Number(n), 100))}%"></span>`).join('');
        const reset = readings.filter(u => u.resets_at && (win || u.used_pct >= 100)).map(u => u.resets_at).sort((a,b)=>a-b).at(-1);
        const resetLabel = reset ? new Date(reset*1000).toLocaleString([], { ...(win?.startsWith('seven_day') ? {weekday:'short'} : {}), hour:'2-digit',minute:'2-digit' }) : '';
        return `<button class="meter${known ? '' : ' unknown'}" data-usage="${esc(provider)}" data-window="${win || ''}" title="Usage windows, reset times and check status${reset ? ` · ${esc(when(reset))}` : ''}"><div class="meter-label"><span>${esc(label)}</span><span>${known ? `${Math.round(value)}%` : 'unknown'}</span></div><div class="track">${marks}<div class="fill ${kind}" style="width:${Math.min(value, 100)}%"></div></div><div class="meta">${reset ? reset > now ? `resets ${esc(resetLabel)}` : 'reset due · checking' : ''}</div></button>`;
      }).join(''));
      if (state.usageProvider) {
        const check = state.limits?.checks?.find(c => c.provider === state.usageProvider);
        setHTML($('#usage-details'), `<p>${esc(state.usageProvider)} · Last checked: ${esc(when(check?.checked_at))}<br>Next check: ${esc(when(check?.next_check))}</p>
          ${usages.filter(u=>u.provider===state.usageProvider).map(u=>`<p><strong>${esc(u.win === 'five_hour' ? '5-hour' : u.win === 'seven_day' ? 'Weekly' : u.win === 'seven_day_fable' ? 'Fable weekly' : u.win)}: ${esc(u.used_pct)}%</strong><br>Reported reset: ${esc(when(u.resets_at))}${u.resets_at && u.resets_at <= Date.now()/1000 ? ' · awaiting confirmation' : ''}</p>`).join('') || '<p>Usage is unknown.</p>'}
          ${check?.error ? `<p class="inline-error">${esc(check.error)}</p>` : ''}<p class="meta launch-project">Checks use account status, not a paid model turn. A reset time alone never proves usage is available. Auto-resume is controlled by the project's config.</p><button type="button" data-check-usage="${esc(state.usageProvider)}"${pendingUsage.has(state.usageProvider) ? ' disabled' : ''}>Check now</button>`);
      }
    }

    function usageLimit(limits, provider, win) {
      return (provider === 'claude' ? limits[`claude_${win}`] : limits[provider]) || {soft:null,hard:null};
    }
