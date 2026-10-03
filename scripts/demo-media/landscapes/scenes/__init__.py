"""The scene catalogue: name -> (builder, photo size, file name)."""

from . import (alpine_lake, aurora, autumn, canyon, cloud_sea, coastal, dunes, farmland, fjord, forest_fog,
               winter,
               milky_way, ridgelines, volcano)

SCENES = {
    "alpine-lake-dawn": dict(build=alpine_lake.build, size=(3840, 2160), file="Alpine Lake at Dawn.jpg"),
    "ridgelines": dict(build=ridgelines.build, size=(4000, 3000), file="Blue Ridges at Sunrise.jpg"),
    "dunes": dict(build=dunes.build, size=(3840, 2160), file="Dunes at Golden Hour.jpg"),
    "forest-fog": dict(build=forest_fog.build, size=(3000, 4000), file="Pine Forest in Fog.jpg"),
    "cloud-sea": dict(build=cloud_sea.build, size=(3840, 2160), file="Above the Clouds.jpg"),
    "aurora": dict(build=aurora.build, size=(3840, 2160), file="Aurora over the Lake.jpg"),
    "milky-way": dict(build=milky_way.build, size=(3000, 4000), file="Milky Way over the Lake.jpg"),
    "coastal": dict(build=coastal.build, size=(3840, 2160), file="Sea Cliffs Long Exposure.jpg"),
    "farmland": dict(build=farmland.build, size=(4000, 3000), file="Farmland at Sunset.jpg"),
    "volcano": dict(build=volcano.build, size=(3840, 2160), file="Volcanic Island.jpg"),
    "autumn": dict(build=autumn.build, size=(4000, 3000), file="Autumn Valley.jpg"),
    "fjord": dict(build=fjord.build, size=(3840, 2160), file="Fjord in Summer.jpg"),
    "canyon": dict(build=canyon.build, size=(3000, 4000), file="Canyon at Sunset.jpg"),
    "winter": dict(build=winter.build, size=(3840, 2160), file="Winter Forest Sunrise.jpg"),
}
