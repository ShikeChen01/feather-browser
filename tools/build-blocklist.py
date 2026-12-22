#!/usr/bin/env python3
"""
Builds assets/blocklist.txt from permissively licensed sources only.

Sources:
  - Anudeep's Blacklist (https://github.com/anudeepND/blacklist), MIT license,
    pinned to one commit so the result is reproducible.
  - The FEATHER_ORIGINAL and SEEN_ON_POPULAR_SITES lists below, put together for
    this project.

The upstream list names single hosts, often hundreds for one ad company. Where a
domain belongs to a dedicated ad or tracking company, all of it is blocked with a
single entry. Everywhere else only the listed hosts are blocked, because the same
domain also serves ordinary sites.

    python tools/build-blocklist.py            # download the pinned list and build
    python tools/build-blocklist.py --input hosts.txt
"""

from __future__ import annotations

import argparse
from collections import Counter
from pathlib import Path
import urllib.request

UPSTREAM_COMMIT = "8348a4d2a3b5d0e367bc5f2fae91cf949a50361e"
UPSTREAM = f"https://raw.githubusercontent.com/anudeepND/blacklist/{UPSTREAM_COMMIT}/adservers.txt"
OUTPUT = Path(__file__).resolve().parent.parent / "assets" / "blocklist.txt"

# Feather's own list, from the first release of this project.
FEATHER_ORIGINAL = """
1rx.io 2mdn.net 2o7.net 33across.com 360yield.com 3lift.com a-mo.net ad.gt adcolony.com addthis.com addthisedge.com
adform.net adhigh.net adition.com adkernel.com admixer.net admob.com adnxs-simple.com adnxs.com adobedtm.com
adriver.ru adroll.com ads-twitter.com ads.linkedin.com ads.pinterest.com ads.reddit.com ads.tiktok.com ads.yahoo.com
adsafeprotected.com adservice.google.com adsrvr.org adsterra.com adtechus.com advertising.com adyoulike.com agkn.com
alb.reddit.com amazon-adsystem.com amplitude.com an.facebook.com an.yandex.ru analytics.tiktok.com
analytics.twitter.com analytics.yahoo.com aniview.com app-measurement.com applovin.com appsflyer.com
assoc-amazon.com bat.bing.com between-digital.com bidswitch.net bidvertiser.com bluekai.com bounceexchange.com
bouncex.net buysellads.com buzzoola.com carbonads.com carbonads.net casalemedia.com chartbeat.com chartbeat.net
chartboost.com clarity.ms clicky.com comscore.com connatix.com contextweb.com crazyegg.com criteo.com criteo.net
crwdcntrl.net ct.pinterest.com demdex.net disqusads.com districtm.io doubleclick.net doubleverify.com emxdgt.com
events.redditmedia.com everesttech.net exelator.com exoclick.com eyeota.net flashtalking.com freewheel.tv
fullstory.com fwmrm.net gaug.es getclicky.com getintent.com google-analytics.com googleadservices.com
googlesyndication.com googletagmanager.com googletagservices.com gumgum.com heapanalytics.com hilltopads.net
histats.com hotjar.com hotjar.io id5-sync.com improvedigital.com imrworldwide.com indexww.com infolinks.com
inmobi.com innovid.com inspectlet.com ironsrc.com izooto.com juicyads.com kargo.com kissmetrics.com kochava.com
krxd.net liadm.com lijit.com lkqd.net logrocket.io lr-ingest.io luckyorange.com mathtag.com matomo.cloud
mc.yandex.ru media.net mfadsrvr.com mgid.com mixpanel.com moatads.com mopub.com mouseflow.com mxpnl.com nativo.com
nr-data.net omnitagjs.com omtrdc.net onclickads.net onetag-sys.com openx.net outbrain.com outbrainimg.com
pagead2.googlesyndication.com parsely.com permutive.app permutive.com pippio.com pixel.facebook.com popads.net
popcash.net primis.tech propellerads.com pubmatic.com pushcrew.com pushwoosh.com px.ads.linkedin.com quantcount.com
quantserve.com revcontent.com rhythmone.com richaudience.com rlcdn.com rubiconproject.com sc-static.net
scorecardresearch.com seedtag.com segment.io serving-sys.com sharethis.com sharethrough.com singular.net sizmek.com
skimresources.com smaato.net smartadserver.com smartlook.com smilewanted.com snap.licdn.com sovrn.com spotx.tv
spotxchange.com springserve.com statcounter.com static.ads-twitter.com stickyadstv.com supersonicads.com synacor.com
taboola.com tapad.com teads.tv tr.snapchat.com trafficjunky.net tremorhub.com triplelift.com turn.com undertone.com
unityads.unity3d.com unrulymedia.com viglink.com vungle.com woopra.com yandexadexchange.net yieldmo.com zedo.com
zemanta.com zergnet.com
""".split()

# Ad and tracking services seen while loading 40 popular sites in December 2026.
SEEN_ON_POPULAR_SITES = """
a-mx.com activemetering.com adobedc.net adtrafficquality.google affilimate.io affilimatejs.com
analytics-ipv6.tiktokw.us atmtd.com ay.delivery bids.ws bmtrcs.com brandmetrics.com bricks-co.com brightline.tv
btloader.com c2shb.pubgw.yahoo.com ccgateway.net cdn.treasuredata.com cloudflareinsights.com colossusssp.com
confiant-integrations.net creativecdn.com deepintent.com dv.tech eu-1-id5-sync.com fastclick.net hadronid.net
hs-analytics.net id5-tech.io im-apps.net intentiq.com knotch-cdn.com knotch.com knotch.it media6degrees.com
mgaru.dev mygaru.com nexx360.io openxcdn.net optable.co prmutv.co rtbhouse.com sail-horizon.com sail-track.com
sensic.net servenobid.com simpli.fi spadsync.com sparteo.com the-ozone-project.com track-na2.hubspot.com
trackonomics.net trkn.us yellowblue.io zeotap.com
""".split()

# Dedicated ad, tracking and ad-fraud companies: block the whole domain.
WHOLE_DOMAIN = """
1rx.io 2mdnsys.com 3lift.com 4dsply.com actionx.com actonsoftware.com acuityads.com adadvisor.net adbrain.com
adbucks.com adcolony.com addthis.com adelphic.com adform.net adgear.com adgrx.com adiquity.com adk2.co adk2x.com
adkmob.com adlegend.com admanmedia.com admantx.com admitad.com admob.com adnium.com adomik.com adotmob.com
adrecover.com adriver.ru adroll.com adrtx.net adsame.com adsnative.com adsrvr.org adsymptotic.com adtech.de
adtechjp.com adtechus.com adthink.com adups.com advertising.com adx.io adzmedia.com agkn.com aimtell.com akstat.io
alexametrics.com alphonso.tv amobee.com appier.net applovin.com applvn.com appnext.com appnexus.com apsalar.com
atlassolutions.com atomex.net auditude.com avocet.io bapb.gdn beginads.com betrad.com blis.com blismedia.com
bombora.com bouncex.com brandreachsys.com brealtime.com browsiprod.com btttag.com buysellads.com c1exchange.com
carambo.la casalemedia.com chartbeat.net chartboost.com choozle.com clickagy.com clicktale.net clmbtech.com cnzz.com
company-target.com connexity.net contextly.com contextweb.com coremetrics.com criteo.com criteo.net crittercism.com
crowdynews.com cxense.com deployads.com domdex.com dotomi.com doubleverify.com duapps.com dynamoads.com ebz.io
effectivemeasure.net engagio.com evergage.com evyy.net exelator.com exoclick.com exosrv.com firstimpression.io
free-counters.co.uk fyber.com g2afse.com go2affise.com gumgum.com heyzap.com histats.com hoverr.media
imrworldwide.com inclk.com indexww.com infolinks.com inmobi.com intellitxt.com ironbeast.io juicyads.com
kameleoon.eu keywee.co kissmetrics.com lijit.com localytics.com measurementapi.com media-412.com mediaplex.com
mediavine.com mediavoice.com ministryofads.com mktoresp.com mookie1.com mouseflow.com mpstat.us msads.net mtburn.com
mtraction.com news-subscribe.com notifychheck.com ojrq.net onaudience.com onetag.com onscroll.com onthe.io openx.net
optimove.net outbrainimg.com parsely.com perfectaudience.com petametrics.com polarmobile.com propellerads.com
pubmatic.com pubnative.net puserving.com pushengage.com quantserve.com rayjump.com remarketingpixel.com reporo.net
rfihub.com rlcdn.com rtk.io rubiconproject.com servebom.com smaato.com smaato.net smartclick.net smi2.net smi2.ru
snapads.com snigelweb.com snoobi.com solocpm.com sonobi.com startappnetwork.com steepto.com stickyadstv.com
switchadhub.com tacoda.net tapjoy.com targetserving.com teads.tv themoneytizer.com tlnk.io trafficfactory.biz
trafficforce.com traffichunt.com trafficjunky.net trafficshop.com tribalfusion.com triplelift.com tynt.com umeng.co
umeng.com veinteractive.com vertamedia.com veruta.com videoplaza.tv vidible.tv viglink.com vizury.com voluumtrk.com
webtrekk.net webvisor.com xapads.com xpanama.net yieldlab.net yieldmo.com youboranqs01.com zedo.com zog.link
""".split()

# Never take these, or anything under them, from the upstream list:
#   bot checks and captchas, which lock visitors out when they cannot load,
#   link redirects, which would make links fail,
#   sign-in, consent, fonts, scripts and video that pages need to work.
NEVER = """
ajax.googleapis.com apis.google.com app.link captcha-delivery.com cdn.jsdelivr.net cdnjs.cloudflare.com
challenges.cloudflare.com fonts.googleapis.com fonts.gstatic.com fundingchoicesmessages.google.com hcaptcha.com
imasdk.googleapis.com onelink.me perimeterx.net px-cdn.net px-client.net px-cloud.net recaptcha.net t.co unpkg.com
""".split()

# One company giving every customer a host adds thousands of entries of little value.
MAX_HOSTS_PER_DOMAIN = 25
TWO_PART_SUFFIXES = {"ac", "co", "com", "edu", "go", "gov", "ne", "net", "or", "org"}


def site_of(host: str) -> str:
    parts = host.split(".")
    keep = 3 if len(parts) > 2 and parts[-2] in TWO_PART_SUFFIXES and len(parts[-1]) == 2 else 2
    return ".".join(parts[-keep:])


def under(host: str, domains: set[str]) -> bool:
    """Whether `host` is one of `domains` or below one."""
    parts = host.split(".")
    return any(".".join(parts[i:]) in domains for i in range(len(parts) - 1))


def build(hosts_file: str) -> list[str]:
    hosts = {line.split()[1].lower() for line in hosts_file.splitlines() if line.startswith("0.0.0.0 ")}
    never = set(NEVER)
    whole = {*FEATHER_ORIGINAL, *SEEN_ON_POPULAR_SITES, *WHOLE_DOMAIN}
    # Hosts the upstream list names as a bare domain are blocked as a whole there too.
    per_site = Counter(site_of(h) for h in hosts if site_of(h) not in hosts)
    wanted = whole | {
        h for h in hosts if not under(h, never) and per_site[site_of(h)] <= MAX_HOSTS_PER_DOMAIN
    }
    return sorted(h for h in wanted if "." not in h or not under(h.split(".", 1)[1], wanted))


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--input", type=Path, help="use this copy of the upstream list")
    args = parser.parse_args()
    if args.input:
        text = args.input.read_text(encoding="utf-8")
    else:
        with urllib.request.urlopen(UPSTREAM, timeout=60) as reply:
            text = reply.read().decode("utf-8")
    domains = build(text)
    header = f"""\
# Feather Browser built-in advertising & tracking domain blocklist.
# A domain listed here blocks both the domain and all of its subdomains.
#
# Built by tools/build-blocklist.py from Anudeep's Blacklist, MIT license,
# Copyright (c) 2018 Anudeep ND (https://github.com/anudeepND/blacklist,
# commit {UPSTREAM_COMMIT[:12]}), and Feather's own list.
# Change that script rather than this file.
#
# To extend this list locally, place a blocklist.txt file (one domain per line
# or hosts-file format) next to config.json in %LOCALAPPDATA%\\Feather.

"""
    OUTPUT.write_text(header + "\n".join(domains) + "\n", encoding="utf-8", newline="\n")
    print(f"{len(domains)} domains, {OUTPUT.stat().st_size / 1024:.0f} KiB")


if __name__ == "__main__":
    main()
