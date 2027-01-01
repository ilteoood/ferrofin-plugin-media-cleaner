export const pluginId = '__FERROFIN_PLUGIN_ID__'

const defaultScheduledTasks = [
    { id: 'MediaCleanup', intervalTicks: 864000000000 },
    { id: 'LeavingSoonRefresh', intervalTicks: 216000000000 },
]

// shortcut: applies defaults only when a settings page opens and re-adds them if all triggers are cleared; remove when the host supports default triggers (Ferrofin v1.7.0)
export function ensureDefaultScheduledTaskTriggers() {
    return ApiClient.getScheduledTasks().then(tasks => Promise.all(
        defaultScheduledTasks.map(defaultTask => {
            const key = `wasm-${pluginId}-${defaultTask.id}`
            const task = (tasks || []).find(candidate => candidate.Key === key)
            if (!task) {
                console.warn('[MediaCleaner] Scheduled task not found', key)
                return undefined
            }
            if ((task.Triggers || []).length > 0) return undefined
            return ApiClient.updateScheduledTaskTriggers(task.Id, [
                { Type: 'IntervalTrigger', IntervalTicks: defaultTask.intervalTicks },
            ])
        })
    )).catch(error => {
        console.warn('[MediaCleaner] Could not apply default scheduled task triggers', error)
    })
}

export function getTabs() {
    const tabs = [
        {
            href: getConfigurationPageUrl('MediaCleaner'),
            name: 'Rules'
        },
        {
            href: getConfigurationPageUrl('MediaCleaner_Advanced'),
            name: 'Advanced'
        },
        {
            href: getConfigurationPageUrl('MediaCleaner_LeavingSoonReview'),
            name: 'Leaving Soon keeps'
        },
        {
            href: getConfigurationPageUrl('MediaCleaner_Troubleshooting'),
            name: 'Troubleshooting'
        },
    ]
    return tabs
}

// compatibility layer with pre 10.9
export function setTabs(unused, selectedIndex, itemsFn) {
    const $tabs = document.querySelector('.pluginConfigurationPage:not(.hide) #navigationTabs')
    $tabs.innerHTML = ''

    let i = 0
    for (const tab of itemsFn()) {
        const elem = document.createElement("a")
        elem.textContent = tab.name
        elem.href = tab.href
        elem.addEventListener('click', (e) => {
            if (e.button !== 0 || e.metaKey || e.ctrlKey || e.shiftKey || e.altKey) return
            e.preventDefault()
            window.location.replace(tab.href)
        })
        elem.className = 'emby-button' + (i === selectedIndex ? ' ui-btn-active' : '')
        elem.dataset.role = 'button'

        i++
        $tabs.appendChild(elem)
    }
    ensureDefaultScheduledTaskTriggers()
}

export const TabGeneral = 0
export const TabAdvanced = 1
export const TabLeavingSoonReview = 2
export const TabTroubleshooting = 3

const getConfigurationPageUrl = (name) => '#/configurationpage?name=' + encodeURIComponent(name)

export function fireEvent(elements, event) {
    elements = Array.isArray(elements) ? elements : [elements]
    elements.forEach(x => x.dispatchEvent(new Event(event)))
}
