## app

app-current-this-computer = this computer
app-link-this-computer = this computer
app-not-connected = Not connected
app-night-brightness = Night brightness
app-dims-every-red-image-viewer-lower-it-as = Dims every red and the image viewer. Lower it as your eyes adapt.
app-plate-solving = Plate solving
app-reduce-motion = Reduce motion
app-go-capture = Go to capture
app-starting = Starting
app-offline = Offline
app-connected = Connected
app-connecting = Connecting
app-choose-connection = Choose a connection
app-exposing = exposing
app-centering = centering
app-moving = moving
app-active = active

app-read-interface-failed = Could not read interface settings ({ $error }).
app-read-workstation-failed = Could not read workstation settings ({ $error }).
app-save-workstation-failed = Could not save workstation settings ({ $error }).
app-save-interface-failed = Could not save interface settings ({ $error }).
app-service-needs-token = The Ferrosky service on this computer asks you to sign in. Choose “Find a computer and sign in” and enter the password, or enter a token below.
app-dither-failed = Dither failed: { $error }
app-job-progress = { $job }: { $stage }, { $percent }%
app-job-progress-exposing = { $job }: exposing, { $percent }%
app-capture-progress = Frame { $frame } of { $count }, { $left } left{ $stage ->
    [downloading] , downloading
    [saving] , saving
   *[other] {""}
}

hips-intro = Download photographic sky images to the connected host for offline use. Higher orders include lower ones and show finer detail.
hips-connect = Connect to a host to manage its sky images.
hips-refresh = Refresh
hips-cancel = Stop
hips-failed = The operation failed. Refresh to check the stored files.
hips-stopped = Stopped. Download again to fetch only the missing files.
hips-finished = Finished
hips-stored = Stored
hips-free = Free on host
hips-confirm = Delete all downloaded DSS2 images on this host? This includes every resolution.
hips-keep = Keep images
hips-delete = Delete all DSS2 images
hips-order = Level of detail
hips-files = files stored
hips-ready = Available offline at this level
hips-needed = Estimated additional space
hips-space = Not enough space. Choose a lower level or free space on the host.
hips-download = Download
hips-resume = Download missing files
hips-job = Download DSS2 images
hips-clear = Clear data
hips-title = DSS2 Color / STScI, NASA, CDS

atlas-pack-upload = Choose PNG ...
atlas-pack-help = Choose a 2:1 PNG with transparent sky, north on the left and east one quarter across. Upload replaces the custom landscape on the connected computer.
atlas-pack-error = Check the PNG format, transparency and size (up to 4096 x 2048 and 8 MiB).
atlas-dss = Sky picture
atlas-survey = Sky survey
atlas-survey-help = Only DSS2 Color works without internet. Ferrosky loads the others while you look at them.
atlas-survey-credit = { $survey }: { $credit }
atlas-survey-down = { $survey } does not answer. You see DSS2 Color.
atlas-survey-retry = Try again
atlas-survey-empty = { $survey } has no pictures of this place. Choose another sky survey under Layers.
atlas-show = Show in Celestia Atlas
atlas-find = Find an object, e.g. M 31
atlas-layers = Layers
atlas-frame = Framing
atlas-zoom-in = Zoom in
atlas-zoom-out = Zoom out
atlas-grid = Coordinate grid
atlas-labels = Names
atlas-mirror = Mirrored
atlas-horizon = Landscape
atlas-online = Load missing pictures from the internet
atlas-no-site = Enter your site in the settings first.
atlas-chart = Sky chart. Pan with arrows, zoom with plus and minus, select with Enter.
atlas-empty = No objects found
atlas-missing = Sky pictures are missing for this part.
atlas-center = Slew and center
atlas-sequence = Add to sequence
atlas-downloads = Download sky images
atlas-overlap = Overlap
atlas-angle = Rotation
atlas-manual = Other camera or optics
atlas-pixel = Pixel pitch
atlas-focal = Focal length
atlas-no-camera = Connect a camera or enter other optics.
atlas-saved = Kept
atlas-save = Keep mosaic
atlas-mosaic-title = Mosaic sequence
atlas-append = Append panels to the active sequence
atlas-append-note = Keep current start and end actions. Appending resets editor undo history.
atlas-append-action = Append panels
atlas-no-area = The active sequence has no target area. Create a new sequence instead.
atlas-offset = Left edge azimuth
atlas-apply = Apply
atlas-invalid = Enter date and time like this: 24.12.2026 21:30
atlas-pause = Pause
atlas-play = Play
atlas-horizontal = Keep horizon level
atlas-north = North
atlas-east = East
atlas-south = South
atlas-west = West
atlas-field-missing = Connect a camera and set the focal length in your profile.
atlas-footprint = Show field
atlas-pa = Manual position angle
atlas-fit = Fit camera field
atlas-legend = The cross is the position of the telescope, the dashed outline the field of the camera.
atlas-time = Time
atlas-locate = Show telescope
atlas-follow = Follow
atlas-unfollow = Stop following
atlas-now = Now
atlas-simulation = Time preview: { $time }
atlas-no-mount = The mount reports no position.
atlas-middle = Map centre
atlas-telescope = Telescope
atlas-pack = Landscape picture
atlas-pack-none = Plain horizon
atlas-pack-custom = Own panorama
atlas-pack-meadow = Meadow
atlas-pack-own = Use an own panorama
atlas-keep = Keep
atlas-below-horizon = below the horizon
atlas-set = has set
atlas-altitude = altitude { $degrees }°
atlas-visible-until = visible until { $time }
atlas-visible-from = visible from { $time }
atlas-reason-mount = Connect the mount first to move the telescope here.
atlas-reason-preview = The telescope does not move during the time preview.
atlas-reason-busy = The mount is busy.
atlas-reason-camera = Precise centering needs a free camera.
atlas-clock = Date and time
atlas-clock-hint = Shows the sky at another time.
atlas-back-to-now = Back to now
atlas-look = Look
atlas-columns = Columns
atlas-rows = Rows
atlas-sensor-width = Sensor width (px)
atlas-sensor-height = Sensor height (px)
atlas-field = Field { $width }° x { $height }°, { $scale }" per pixel
atlas-frame-remove = Remove frame
atlas-file-choose = Take from a picture
atlas-file-browse = Picture on the Ferrosky computer
atlas-file-up = Back
atlas-file-more = Show more
atlas-file-none = There are no FITS or XISF pictures here.
atlas-file-choosing = Choose a FITS or XISF picture.
atlas-file-sending = Sending the picture
atlas-file-solving = Finding the position of the picture
atlas-file-read = Framing taken over, the picture had its position.
atlas-file-solved = Framing taken over, plate solving found the position.
atlas-file-differs = The picture shows { $width }° x { $height }°, your camera { $own_width }° x { $own_height }°. The thin line is the field of the picture.
atlas-file-field = The picture shows { $width }° x { $height }°. The thin line is its field.
atlas-file-network = Ferrosky does not open files from network paths. Copy the picture to this computer first.
app-exit-question = Close Ferrosky?
app-exit-local = Ferrosky keeps running in the background while jobs or guiding are active. When idle, it can shut down and disconnect phones and browsers.
app-exit-independent = Closing this window does not stop Ferrosky on the connected computer or its jobs.
app-exit-close = Close window
app-exit-stay = Keep open
app-start-graphics =
    Ferrosky found no way to draw its window. Please update the driver of the graphics card. You can use Ferrosky in the browser until then.

    { $reason }

    A report is in { $folder }
app-start-failed =
    Ferrosky had to close because of an error. Please report it on GitHub and attach the newest file of this folder: { $folder }

    { $reason }
