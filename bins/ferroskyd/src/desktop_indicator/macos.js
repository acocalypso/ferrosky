// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

ObjC.import('Cocoa');
ObjC.bindFunction('kill', ['int', ['int', 'int']]);

const env = $.NSProcessInfo.processInfo.environment;
const gui = ObjC.unwrap(env.objectForKey('FERROSKY_INDICATOR_GUI'));
const endpointFile = ObjC.unwrap(env.objectForKey('FERROSKY_INDICATOR_ENDPOINT'));
const daemonPid = Number(ObjC.unwrap(env.objectForKey('FERROSKY_INDICATOR_PID')));
const application = $.NSApplication.sharedApplication;

function endpoint() {
    try {
        const raw = $.NSString.stringWithContentsOfFileEncodingError(
            endpointFile, $.NSUTF8StringEncoding, null,
        );
        const record = JSON.parse(ObjC.unwrap(raw));
        if (record.pid === daemonPid && /^127\.0\.0\.1:[1-9][0-9]{0,4}$/.test(record.address)) {
            return record;
        }
    } catch (error) {}
    return null;
}

function getJson(record, path) {
    const url = $.NSURL.URLWithString('http://' + record.address + '/api/v1' + path);
    const request = $.NSMutableURLRequest.requestWithURL(url);
    request.setTimeoutInterval(2);
    request.setValueForHTTPHeaderField('Bearer ' + record.token, 'Authorization');
    const response = Ref();
    const data = $.NSURLConnection.sendSynchronousRequestReturningResponseError(request, response, null);
    if (!data || data.isNil()) throw new Error('no response');
    return JSON.parse(ObjC.unwrap($.NSString.alloc.initWithDataEncoding(data, $.NSUTF8StringEncoding)));
}

// Describe running work, or null when idle. An unreadable status counts as active.
function activity(record) {
    try {
        const work = [];
        for (const job of getJson(record, '/jobs?state=running&limit=20').items) {
            if (job.kind === 'sequence.run') work.push('a sequence');
            else if (/capture|liveView/.test(job.kind)) work.push('a capture');
            else work.push('a ' + job.kind + ' job');
        }
        const guider = getJson(record, '/guider/state');
        if (['looping', 'selected', 'calibrating', 'guiding', 'lostLock', 'reacquiring'].includes(guider.state)) {
            work.push('guiding');
        }
        return work.length ? [...new Set(work)].join(', ') : null;
    } catch (error) {
        return 'work whose status could not be read';
    }
}

function confirmStop(work) {
    const alert = $.NSAlert.alloc.init;
    alert.setMessageText('Stop Ferrosky?');
    alert.setInformativeText('Ferrosky is running ' + work + '. Stopping now aborts it.');
    alert.addButtonWithTitle('Keep running');
    alert.addButtonWithTitle('Stop');
    application.activateIgnoringOtherApps(true);
    return alert.runModal === $.NSAlertSecondButtonReturn;
}

ObjC.registerSubclass({
    name: 'FerroskyIndicator',
    superclass: 'NSObject',
    methods: {
        'openFerrosky:': {
            types: ['void', ['id']],
            implementation: function () {
                const path = gui.replace(/\/Contents\/MacOS\/[^/]+$/, '');
                $.NSWorkspace.sharedWorkspace.openURL($.NSURL.fileURLWithPath(path));
            },
        },
        'stopFerrosky:': {
            types: ['void', ['id']],
            implementation: function () {
                const record = endpoint();
                if (!record) return;
                const work = activity(record);
                if (work && !confirmStop(work)) return;
                const url = $.NSURL.URLWithString('http://' + record.address + '/api/v1/system/shutdown');
                const request = $.NSMutableURLRequest.requestWithURL(url);
                request.setHTTPMethod('POST');
                request.setTimeoutInterval(2);
                request.setValueForHTTPHeaderField('Bearer ' + record.token, 'Authorization');
                const config = $.NSURLSessionConfiguration.ephemeralSessionConfiguration;
                config.setConnectionProxyDictionary($({}));
                $.NSURLSession.sessionWithConfiguration(config).dataTaskWithRequest(request).resume;
            },
        },
        'checkDaemon:': {
            types: ['void', ['id']],
            implementation: function () {
                if ($.kill(daemonPid, 0) !== 0 || !endpoint()) application.terminate(null);
            },
        },
    },
});

application.setActivationPolicy($.NSApplicationActivationPolicyAccessory);
const target = $.FerroskyIndicator.alloc.init;
const menu = $.NSMenu.alloc.initWithTitle('Ferrosky running');
function addItem(title, action) {
    const item = $.NSMenuItem.alloc.initWithTitleActionKeyEquivalent(title, action, '');
    item.setTarget(target);
    menu.addItem(item);
}
addItem('Open Ferrosky', 'openFerrosky:');
addItem('Stop Ferrosky', 'stopFerrosky:');
const item = $.NSStatusBar.systemStatusBar.statusItemWithLength($.NSVariableStatusItemLength);
item.button.setTitle('Ferrosky');
item.setMenu(menu);
$.NSTimer.scheduledTimerWithTimeIntervalTargetSelectorUserInfoRepeats(1, target, 'checkDaemon:', null, true);
application.run;
