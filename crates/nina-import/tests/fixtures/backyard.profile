<Profile xmlns="http://schemas.datacontract.org/2004/07/NINA.Profile" xmlns:i="http://www.w3.org/2001/XMLSchema-instance">
  <AstrometrySettings i:type="AstrometrySettings"><Elevation>310</Elevation><HorizonFilePath>C:\horizon.hrz</HorizonFilePath><Latitude>47.5</Latitude><Longitude>8.25</Longitude><Observatory>Hut</Observatory><Observer>Sam</Observer><Site>Garden</Site></AstrometrySettings>
  <CameraSettings><BinningX>1</BinningX><CoolingDuration>5</CoolingDuration><Gain>100</Gain><Id>ASCOM.Camera</Id><LastDeviceName>ASI533MC Pro</LastDeviceName><Offset>30</Offset><PixelSize>3.76</PixelSize><Temperature>-10</Temperature><WarmingDuration>0</WarmingDuration></CameraSettings>
  <FilterWheelSettings><FilterWheelFilters xmlns:a="http://schemas.datacontract.org/2004/07/NINA.Core.Model.Equipment">
    <a:FilterInfo><a:_autoFocusBinning><a:_x>2</a:_x></a:_autoFocusBinning><a:_autoFocusExposureTime>-1</a:_autoFocusExposureTime><a:_autoFocusGain>-1</a:_autoFocusGain><a:_focusOffset>0</a:_focusOffset><a:_name>L</a:_name><a:_position>0</a:_position></a:FilterInfo>
    <a:FilterInfo><a:_autoFocusExposureTime>10</a:_autoFocusExposureTime><a:_focusOffset>-35</a:_focusOffset><a:_name>Ha</a:_name><a:_position>1</a:_position></a:FilterInfo>
  </FilterWheelFilters><Id>ZWO.EFW</Id></FilterWheelSettings>
  <FlatDeviceSettings><Id>No_Device</Id><TrainedFlatExposureSettings>
    <TrainedFlatExposureSetting><Binning><_x>1</_x><_y>1</_y></Binning><Brightness>40</Brightness><Filter>1</Filter><Gain>100</Gain><Offset>-1</Offset><Time>2.5</Time></TrainedFlatExposureSetting>
    <TrainedFlatExposureSetting><Brightness>10</Brightness><Filter>7</Filter><Time>1</Time></TrainedFlatExposureSetting>
  </TrainedFlatExposureSettings></FlatDeviceSettings>
  <FocuserSettings><AutoFocusCurveFitting>HYPERBOLIC</AutoFocusCurveFitting><AutoFocusExposureTime>4</AutoFocusExposureTime><AutoFocusInitialOffsetSteps>5</AutoFocusInitialOffsetSteps><AutoFocusNumberOfFramesPerPoint>2</AutoFocusNumberOfFramesPerPoint><AutoFocusStepSize>60</AutoFocusStepSize><BacklashCompensationModel>OVERSHOOT</BacklashCompensationModel><BacklashIn>0</BacklashIn><BacklashOut>120</BacklashOut><Id>ASCOM.Focuser</Id></FocuserSettings>
  <GuiderSettings><DitherPixels>4</DitherPixels><GuiderName>PHD2</GuiderName><PHD2ServerPort>4400</PHD2ServerPort><PHD2ServerUrl>localhost</PHD2ServerUrl></GuiderSettings>
  <ImageFileSettings><FilePath>Z:\astro</FilePath><FilePattern>$$DATEMINUS12$$\$$TARGETNAME$$\$$IMAGETYPE$$_$$FILTER$$_$$FRAMENR$$</FilePattern><FilePatternDARK>$$DATE$$\$$WHAT$$</FilePatternDARK><FileType>XISF</FileType></ImageFileSettings>
  <MeridianFlipSettings><AutoFocusAfterFlip>true</AutoFocusAfterFlip><MaxMinutesAfterMeridian>12</MaxMinutesAfterMeridian><MinutesAfterMeridian>5</MinutesAfterMeridian><Recenter>true</Recenter></MeridianFlipSettings>
  <Name>Backyard 533</Name>
  <PlateSolveSettings><PlateSolverType>ASTAP</PlateSolverType></PlateSolveSettings>
  <TelescopeSettings><FocalLength>400</FocalLength><FocalRatio>5</FocalRatio><Id>EQMOD</Id><LastDeviceName>EQ6-R</LastDeviceName><Name>ED80</Name></TelescopeSettings>
</Profile>
