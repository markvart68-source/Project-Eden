# Právní šablony Project Eden / Legal templates

Tyto dokumenty jsou **šablony pro provozovatele**, ne právní rada.
Před zapnutím veřejného režimu je provozovatel musí doplnit,
přizpůsobit skutečnému provozu a nechat zkontrolovat podle práva
svého státu. Neúplné nebo nepravdivé údaje v podmínkách mohou být
horší než žádné podmínky.

These documents are **operator templates**, not legal advice. Before
enabling public mode, the operator must complete them, adapt them to
the actual service and have them checked under local law.

## Dokumenty / Documents

- [Podmínky používání (česky)](terms-of-use.cs.md)
- [Terms of Use (English)](terms-of-use.en.md)
- [Zásady soukromí (česky)](privacy-policy.cs.md)
- [Privacy Policy (English)](privacy-policy.en.md)

Ve veřejném režimu server tytéž texty servíruje na
`/public/terms`, `/public/terms?lang=en`, `/public/privacy`
a `/public/privacy?lang=en`. Zástupné údaje se doplní z konfigurace
`public_operator_name`, `public_operator_contact`,
`public_operator_jurisdiction` a `public_legal_effective_date`.
Prázdné údaje se zobrazí jako viditelné `[DOPLNIT: …]` /
`[COMPLETE: …]`, aby provozovatel nezapomněl šablonu dokončit.

## Checklist provozovatele

1. Doplnit právní jméno/název, adresu nebo jiný zákonem vyžadovaný
   identifikační údaj, kontaktní e-mail, stát/jurisdikci a datum
   účinnosti. Pro DSA určit kontaktní místo pro uživatele i orgány.
2. Ověřit, kdo je správcem osobních údajů, kdo jsou zpracovatelé
   (hosting/VPS, SMTP, TSTO, zálohy, Discord, případná analytika)
   a zda data odcházejí mimo EU/EHP. Uzavřít potřebné smlouvy.
3. Nastavit skutečné doby uchovávání účtů, logů, záloh, auditů,
   moderace a smazaných měst; sladit je se Zásadami soukromí.
4. Rozhodnout minimální věk podle státu hráče. GDPR čl. 8 má
   výchozí věk 16 let, členské státy mohou snížit nejvýše na 13;
   v Česku je věk pro souhlas 15 let. Samostatně platí pravidla
   způsobilosti uzavřít smlouvu.
5. Zajistit hlášení nezákonného obsahu, odůvodnění moderace,
   odvolání, transparentnost a postup při ohrožení života/bezpečnosti
   podle Digital Services Act, pokud se na službu vztahuje.
6. Nepoužívat analytické/marketingové cookies ani podobné ukládání
   do zařízení bez předchozího souhlasu. Nezbytné cookies popsat.
7. Pokud provozovatel prodává přístup, donuty nebo jiné digitální
   plnění, doplnit spotřebitelské informace, cenu, daně, platbu,
   odstoupení od smlouvy, reklamace a případné předplatné. Samotná
   šablona placený prodej neřeší.
8. Ověřit práva k názvům, grafice, DLC, klientovi a dalšímu obsahu.
   Project Eden je neoficiální fanouškovský projekt bez spojení,
   sponzorství, schválení nebo podpory EA, Disney či Fox.
   Provozovatel nesmí tvrdit ani naznačovat opak, nečiní si nárok
   na jejich ochranné známky a šablona žádnou licenci k jejich
   obsahu nevytváří.
9. Při podstatné změně podmínek zvýšit `public_tos_version`,
   oznámit změnu předem přiměřeným způsobem a vynutit nové přijetí.
   Zásady soukromí verzovat přes `public_privacy_version`.
10. Připravit postup pro žádosti subjektů údajů, bezpečnostní
    incidenty, oznámení dozorovému úřadu do 72 hodin, pokud je
    vyžadováno, a informování dotčených osob při vysokém riziku.

## Právní rámec použitý při přípravě

- Nařízení (EU) 2016/679 (GDPR), zejména čl. 5–8, 12–22, 24–35.
- Směrnice 2002/58/ES (ePrivacy), zejména čl. 5 odst. 3 o ukládání
  informací do koncového zařízení a přístupu k nim.
- Nařízení (EU) 2022/2065 (Digital Services Act), zejména čl. 11–18
  pro zprostředkovatelské a hostingové služby.
- Směrnice 2011/83/EU o právech spotřebitelů a směrnice (EU)
  2019/770 o digitálním obsahu a digitálních službách, pokud je
  služba nabízena spotřebitelům, zejména za úplatu nebo osobní údaje.
- Směrnice 2001/29/ES a směrnice (EU) 2019/790 o autorském právu,
  nařízení (EU) 2017/1001 o ochranné známce EU a národní právo.
- Národní předpisy státu provozovatele a hráčů, zejména o dětech,
  spotřebitelích, elektronických komunikacích, daních a odpovědnosti.

Oficiální shrnutí autorskoprávní směrnice:
<https://eur-lex.europa.eu/EN/legal-content/summary/copyright-and-related-rights-in-the-digital-single-market.html>
