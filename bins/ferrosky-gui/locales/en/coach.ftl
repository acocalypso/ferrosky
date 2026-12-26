## Guiding Coach: sessions, findings, live hints, guide algorithms and reports.

## API failures (shared with other views through coach::ApiError).

coach-error-busy = Not possible right now: { $detail }
coach-error-unsupported = Not available with this guider (PHD2 is not supported): { $detail }
coach-error-not-found = Not found: { $detail }
coach-error-rejected = The values were rejected: { $detail }
coach-error-unreachable = Ferrosky is not reachable ({ $error }).

## Severity, steps, states and other daemon codes.

coach-severity-good = Good
coach-severity-warning = Warning
coach-severity-problem = Problem
coach-severity-info = Information
coach-step-camera-check = Camera check
    .tooltip = Exposure and gain combinations: SNR, HFD, jitter
coach-step-calibrating = Calibration
coach-step-drift = Drift
    .tooltip = Unguided drift, seeing and periodic error
coach-step-mount-response = Mount response
    .tooltip = Pulse response and Dec backlash
coach-step-trials = Trials
    .tooltip = Guides with alternative settings and compares the RMS
coach-step-report = Report
coach-step-live = Live
coach-state-pending = Pending
coach-state-running = Running
coach-state-settling = Settling
coach-state-done = Done
coach-state-skipped = Skipped
coach-state-failed = Failed
coach-phase-learning = Learning
coach-phase-adapted = Adapted
coach-phase-off = Off
coach-phase-ready = Ready
coach-phase-predicting = Predicting
coach-phase-negligible = Negligible
coach-direction-north = North
coach-direction-south = South
coach-direction-both = Both
coach-grade-excellent = excellent
coach-grade-good = good
coach-grade-fair = fair
coach-grade-poor = poor
coach-grade-unknown = unknown
coach-trial-current = Current settings
coach-trial-suggestion = Suggestion
coach-trial-variant = Variant
coach-trial-exposure = Shorter exposure
coach-trial-current-repeat = Current settings again

## Session state and messages.

coach-status-running = Running: { $step }, { $percent } % ({ $elapsed } of about { $total })
coach-status-starting = starting
coach-status-complete = Complete
coach-status-cancelled = Cancelled
coach-status-failed = Failed: { $reason }
coach-status-unknown-reason = unknown reason
coach-status-none = No session yet
coach-not-started = The coach did not start: { $reason }
coach-refused = refused
coach-started = Coach session started.
coach-applied =
    { $count ->
        [one] Applied 1 suggestion and saved the settings in the profile.
       *[other] Applied { $count } suggestions and saved the settings in the profile.
    }
coach-forgotten = Periodic error forgotten; learning starts over.

## View.

coach-title = Guiding Coach
coach-intro = Test the camera and mount to get guiding recommendations. Start when the guider is idle.
coach-connect-daemon = Connect to Ferrosky to use the Guiding Coach.
coach-session-running = Session in progress
coach-session-new = New session
coach-skip-step = Skip step
coach-cancel-session = Cancel session
    .tooltip = Stops the coach and restores the temporary settings
coach-options = Options
coach-frames-per-combination = Frames per camera combination
coach-drift-measurement = Drift measurement
coach-trial-time = Guided time per trial
coach-repeat-baseline = Guide with the current settings again after the trials
coach-exposure-trial = Also try shorter exposures (when the exposure is 1.5 s or longer)
coach-allow-calibration = Calibrate when a step needs it
coach-start = Start coach
coach-choose-step = Choose at least one step.
coach-findings = Findings
coach-apply-selected =
    { $count ->
        [0] Apply selected
       *[other] Apply selected ({ $count })
    }
coach-apply-selected-hint = Changes the guiding settings and saves them in the profile
coach-select-all = Select all
coach-clear-selection = Clear
coach-applied-tag = applied
coach-setting-change = { $name }: { $old } to { $value }
coach-live-hints = Live hints
coach-no-hints = No guiding hints right now.
coach-dismiss = Dismiss
coach-algorithms = Guide algorithms
coach-loading-algorithms = Loading guide algorithms...
coach-no-learning = The guider is not using a learning algorithm.
coach-drift-measuring = measuring
coach-dec-drift =
    Dec drift: { $direction } { $drift }{ $valve ->
        [open] {" "}(safety valve open)
       *[closed] {""}
    }
coach-dec-backlash =
    Dec backlash: { $full } ms full reversal, { $reversals ->
        [one] 1 reversal
       *[other] { $reversals } reversals
    }, last compensation { $last } ms
coach-algorithm-stats =
    seeing { $seeing } arcsec, wander { $wander } arcsec, drift { $drift } arcsec/min, { $frames ->
        [one] 1 frame
       *[other] { $frames } frames
    }
coach-periodic-error-phase = Periodic error: { $phase }
coach-periodic-error-curve = period { $period } s, amplitude { $amplitude } arcsec
coach-stable = stable
coach-forget-confirm = Forget the learned periodic error?
coach-forget = Forget
coach-keep = Keep
coach-forget-periodic-error = Forget periodic error
coach-forget-periodic-error-hint = Discards the learned curve; Predictive starts learning again
coach-nothing-learned = Nothing learned yet
coach-no-periodic-error-model = No periodic error model is ready to forget
coach-history = History
coach-loading-reports = Loading coach reports...
coach-no-reports = No coach reports yet.
coach-no-profile = no profile
coach-report-title = { $time }, { $profile }, grade { $grade }
coach-report-title-rms = { $time }, { $profile }, grade { $grade }, RMS { $rms } arcsec
coach-guided-rms = Guided RMS
coach-seeing = Seeing
coach-mount = Mount
coach-backlash = Backlash
coach-polar-error = Polar error
coach-periodic-error = Periodic error
coach-report-steps = Steps: { $steps }
coach-trial-line = { $kind }, { $state }, RMS { $rms } arcsec
coach-trial-line-best = Best trial, { $kind }, { $state }, RMS { $rms } arcsec

## Coach findings and session messages by daemon code (coach/texts.rs).

coach-finding-coach-busy = Another Guiding Coach session is running or the guider is busy.
coach-finding-coach-notConnected = The guide camera is not connected.
coach-finding-coach-nearPole = The mount points at Dec { $declinationDeg }°, too close to the pole: RA guide pulses barely move the star there, so calibration and the RA results would fail. Slew to a declination within ±{ $maxDeclinationDeg }° first, ideally near the celestial equator.
coach-finding-coach-noStar = No usable guide star was found.
coach-finding-coach-noCalibration = This step needs a calibration; calibrating was not allowed.
coach-finding-coach-calibrationFailed = Calibration failed; steps that need a calibration were skipped.
coach-finding-coach-starLost = The guide star was lost during the measurement.
coach-finding-coach-noPulseOutput = No guide output (mount pulse guiding) is connected.
coach-finding-coach-interrupted = The session was interrupted ({ $reason }).
coach-finding-coach-cameraError = The guide camera failed during the camera check.
coach-finding-coach-internal = Internal error in the Guiding Coach.
coach-finding-camera-recommendation = Best camera settings: { $exposureSeconds } s at gain { $gain } (centroid jitter { $jitterArcsec }″, SNR { $snr }, { $stars } stars).
coach-finding-camera-good = The current camera settings are as good as any measured, within the noise (SNR { $snr }, jitter { $jitterArcsec }″).
coach-finding-camera-noFeasible = No exposure/gain combination gave an unsaturated star with SNR of at least 15 ({ $reason }).
coach-finding-camera-snrLow = Star SNR is low ({ $snr }): centroid noise adds about { $noiseArcsec }″ RMS. Use a longer exposure, higher gain, darks or focus.
coach-finding-camera-saturated = The current settings ({ $exposureSeconds } s, gain { $gain }) saturate the guide star; lower gain or exposure.
coach-finding-camera-defocused = Guide stars are large (HFD { $hfdPx } px, { $hfdArcsec }″): focus the guide camera.
coach-finding-camera-fewStars = Only { $stars } usable stars: multi-star guiding cannot average the seeing.
coach-finding-camera-noDarks = No dark library: hot pixels can be mistaken for stars. Build a dark library.
coach-finding-drift-seeing = Seeing (high-frequency star motion) is { $rmsArcsec }″ RMS ({ $level }); guiding cannot beat this floor.
coach-finding-drift-minMove = Suggested min-move from the seeing: RA { $raPx } px, Dec { $decPx } px.
coach-finding-drift-periodicError-learned = RA periodic error ±{ $amplitudeArcsec }″ with a period of { $periodSeconds } s{ $teeth }, learned by Predictive guiding{ $predicting }; max rate { $maxRateArcsecPerSec }″/s.
coach-finding-drift-periodicError-teeth = ({ $wormTeeth } teeth)
coach-finding-drift-periodicError-predicting = , which corrects it in advance
coach-finding-drift-periodicError-period = RA periodic error ±{ $amplitudeArcsec }″ with a period of { $periodSeconds } s, max rate { $maxRateArcsecPerSec }″/s.
coach-finding-drift-periodicError-noPeriod = RA periodic error about ±{ $amplitudeArcsec }″ (period longer than the measurement), max rate { $maxRateArcsecPerSec }″/s.
coach-finding-drift-exposureLimit = Longest exposure before the RA drift exceeds the seeing: { $seconds } s (current exposure { $currentSeconds } s).
coach-finding-drift-polarAlignment = Polar alignment error about { $arcmin }′ (Dec drift { $driftArcsecPerMin }″/min).
coach-finding-drift-wind = { $gustPercent } % of the frames show sudden jumps (wind, vibration).
coach-finding-drift-decGuideMode = Dec drifts steadily ({ $driftArcsecPerMin }″/min) and backlash is large ({ $backlashMs } ms): guide Dec in one direction only, following the drift (Dec guide mode { $mode }).
coach-finding-response-decBacklash-soft = Dec backlash varies with the preceding move (about { $ms } ms after small corrections, { $largeMoveMs } ms after a long move): the play model tracks the gear inside its play and compensates what is left.
coach-finding-response-decBacklash-large = Dec backlash is large (about { $ms } ms at guiding reversals, { $largeMoveMs } ms after a long move): the play model tracks the gear inside its play and compensates what is left.
coach-finding-response-decBacklash-needsPredictive = Dec backlash at guiding reversals about { $ms } ms ({ $arcsec }″); after a long move { $largeMoveMs } ms. The play model would fit this backlash but needs the Predictive Dec algorithm.
coach-finding-response-decBacklash-plain = Dec backlash at guiding reversals about { $ms } ms ({ $arcsec }″); after a long move { $largeMoveMs } ms.
coach-finding-response-minPulse = { $axis } pulses shorter than { $ms } ms hardly move the mount (stiction).
coach-finding-response-asymmetry = { $axis } moves asymmetrically (ratio { $ratio }).
coach-finding-response-rateMismatch = { $axis } moves at { $ratio } times the calibrated rate; recalibrate.
coach-finding-response-good = The mount responds cleanly to guide pulses.
coach-finding-trials-winner = Trial { $id } guided best: { $rmsArcsec }″ vs { $baselineRmsArcsec }″ ({ $improvementPercent } % better).
coach-finding-trials-noImprovement = The current settings guided best ({ $rmsArcsec }″).
coach-finding-trials-nothingToTry = No setting worth a trial; the current settings guided at { $rmsArcsec }″.
coach-finding-trials-conditionsChanged = Conditions changed during the trials (baseline { $changePercent } % different); the comparison is unreliable.
coach-finding-report-seeingLimited = Seeing ({ $seeingArcsec }″) dominates the guided RMS ({ $guidedArcsec }″): the settings are fine.
coach-finding-report-mountLimited = The mount contributes { $mountArcsec }″ of the guided { $guidedArcsec }″: see the mount findings.
coach-finding-report-noImagingScale = Set the imaging camera pixel size and telescope focal length for a grade relative to the image scale.
coach-finding-hint-raOscillation = RA over-corrects (oscillation index { $index }): lower RA aggression.
coach-finding-hint-raSluggish = RA corrects too little (oscillation index { $index }, RA RMS { $rmsRaArcsec }″): raise RA aggression.
coach-finding-hint-pulseLimited = { $percent } % of the { $axis } pulses hit the max pulse duration.
coach-finding-hint-lowSnr = The guide star SNR dropped to { $snr } (clouds, dew?).
coach-finding-hint-decDrift = Dec corrections are one-sided (drift { $driftArcsecPerMin }″/min, polar alignment about { $arcmin }′).
coach-finding-hint-seeingBound = Guiding RMS ({ $rmsArcsec }″) is close to the seeing floor: nothing to tune.
coach-finding-hint-longExposure = Guide exposure { $exposureSeconds } s is long: try { $suggestedSeconds } s, many mounts guide better with shorter exposures.

## Words the daemon sends as parameters.

coach-value-level-good = good
coach-value-level-average = average
coach-value-level-poor = poor
coach-value-axis-Ra = RA
coach-value-axis-Dec = Dec
coach-value-mode-Drift = Drift
coach-value-mode-Auto = Auto
coach-value-mode-North = North
coach-value-mode-South = South
coach-value-mode-Off = Off
coach-value-reason-guiding = guiding started
coach-value-reason-dither = dither
coach-value-reason-stopped = stopped
coach-value-reason-slew = slew
coach-value-reason-trackingOff = tracking off
coach-value-reason-disconnect = device disconnected
coach-value-reason-error = error
coach-value-reason-saturated = saturated
coach-value-reason-lowSnr = SNR too low
coach-value-reason-noStar = no star
coach-detail-calibrating = Calibrating
coach-detail-camera = Setting { $index } of { $total }: { $exposureSeconds } s, { $gain }
coach-detail-drift = Measuring the drift
coach-detail-backlash = Measuring the Dec backlash
coach-detail-pulses = { $ms } ms pulses to the { $direction }
coach-detail-pulses-any = Pulses
coach-detail-trial-settling = Trial { $id } is settling
coach-detail-trial-running = Trial { $id } is running
coach-detail-gain = gain { $gain }
coach-detail-gain-default = gain of the camera
coach-value-direction-North = north
coach-value-direction-South = south
coach-value-direction-East = east
coach-value-direction-West = west
