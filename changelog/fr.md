# Journal des modifications

Changements notables, du plus récent au plus ancien. Le pipeline Deploy refuse de publier tant que
la section Unreleased est vide, et l'estampille avec la version publiée.

## Unreleased

<!-- release banner
title: Quel modèle pour chaque rôle ?
text: Découvrez la configuration d’orchestration du mainteneur de Mixdog, ainsi qu’une variante pour un seul abonnement.
picture: drawn:roles
alt: Lead confiant du travail à Worker, Reviewer et Recherche web, chaque rôle utilisant un modèle différent
open: blog:orchestration-models

title: Mixdog rend-il votre IA moins futée ?
text: Comment Mixdog évite de relire les mêmes instructions et journaux sans réduire l’effort de raisonnement.
picture: drawn:reading
alt: Deux barres pour une même tâche : discussion et fichiers relus sans cesse, et les mêmes lus une seule fois
open: blog:does-mixdog-make-ai-dumber

title: Les stats Mixdog sont publiques
text: Grâce aux partages anonymes, nous publions désormais de vraies statistiques de codage IA pour le bien commun.
picture: drawn:stats
alt: De petites pièces venues de plusieurs personnes s’assemblant pour former un même graphique
open: site:stats
-->

Cette mise à jour retient mieux ce qui a été dit lors de la compaction des longues discussions, permet de corriger en une fois les problèmes détectés par Doctor, et corrige le ralentissement progressif de l’application de bureau après une longue utilisation.

### Nouvelles fonctionnalités

- **Répondre directement sur les cartes** — Ajout de la réponse libre sur les cartes d’approbation, de shell et de secrets également ; les secrets comme les jetons restent dans la carte, même sur téléphone, hors de la discussion.
- **Largeur de la conversation** — Ajout du choix entre Par défaut, Large ou Pleine largeur pour les conversations dans Réglages → Thème (#711).
- **`localhost` sur votre téléphone** — Ajout de l’ouverture directe des pages `localhost` de votre PC dans le panneau navigateur du téléphone. Les pages que le téléphone ne peut pas afficher continuent de s’ouvrir en vue du navigateur du PC.
- **Formules dans les phrases et tableaux** — Ajout de l’affichage de `$...$` sous forme de formules mathématiques dans les phrases et les tableaux. Les prix comme `$10` et les variables comme `$PATH` restent du texte (#712).
- **Réparer les conversations endommagées** — Ajout d’un bandeau au-dessus de la zone de saisie avec « Réparer » pour conserver tout ce qui précède le problème, ou « Continuer dans une nouvelle session » lorsque la réparation est impossible (#702).
- **Doctor** — Ajout d’un bouton de correction par problème et de « Tout corriger » pour les problèmes corrigibles automatiquement dans Doctor (ouvert via « Lancer le diagnostic » dans Réglages → Système → Diagnostic).
- **Part quotidienne des modèles** — Ajout dans Statistiques d’une courbe montrant l’évolution jour après jour de la part des cinq modèles les plus utilisés.
- **Tutoriel** — Le guide après l’onboarding sur PC présente désormais les écrans principaux étape par étape, avec « Afficher à nouveau » dans Réglages → Général → Tutoriel pour le rouvrir à tout moment.

### Modifications

- Dans les discussions avec un bot, celui-ci affiche désormais dans une carte toute la publication, le commentaire ou l’e-mail qu’il s’apprête à envoyer via le navigateur afin de le modifier avant l’envoi ; joindre des fichiers et se connecter ne demandent plus de confirmation.
- Sur téléphone, les fichiers volumineux s’ouvrent désormais aussi, les vidéos se lisent et se parcourent pendant le téléchargement, et les fichiers Office dans Visualiser se téléchargent en version originale.
- Dans Visualiser, les fichiers s’enregistrent désormais en version originale, les images zoomées se déplacent par glisser-déposer et les images hautes s’ouvrent à la largeur du panneau.
- La vue du navigateur du PC sur votre téléphone est désormais plus nette et plus fluide.
- Statistiques prend désormais en charge des périodes personnalisées jusqu’à 90 jours, et Performances liste les modèles par niveau de raisonnement.
- Dans Statistiques, le niveau recommandé s’appuie désormais toujours sur les 30 derniers jours et ne s’affiche que s’il économise nettement votre quota.
- La page Sponsors dans Réglages charge désormais les sponsors et contributeurs actuels, et affiche la dernière liste hors ligne.
- Les commandes en arrière-plan, comme les serveurs, ne marquent plus une conversation comme en cours, sauf si l’agent les attend.
- Sous Windows, l’application ralentit désormais moins lorsque les builds ou les tests occupent tout le processeur.
- Les réponses et conversations très longues s’ouvrent désormais plus vite, en commençant par la fin (#709).
- Les pages, vidéos et Visualiser masqués dans l’application de bureau se mettent désormais en veille pour consommer moins de mémoire ; les appels, les enregistrements, la lecture audio et l’image dans l’image continuent.
- L’icône de l’application n’a plus de bordure argentée et reste désormais plus nette en petite taille.
- Les boutons ont été ajustés : en bas sur téléphone ils partagent la largeur, les boutons d’ajout des listes utilisent une icône plus, et Supprimer/Retirer utilisent un texte rouge et un bouton de confirmation rouge plein.
- Sur PC, les menus déroulants s’adaptent désormais à la largeur de leur texte au lieu de s’étirer sur toute la colonne, afin que la flèche reste juste à côté du texte.
- Sur tablette et PC à écran tactile, les boutons visibles uniquement au survol apparaissent désormais au toucher, comme retirer une pièce jointe ou ouvrir et annuler un fichier modifié ; la liste des branches dans Contrôle de code source dispose d’un menu `⋯`.
- Sur PC et téléphone, le bouton de modèle affiche désormais « Connecter un fournisseur » lorsqu’aucun fournisseur n’est connecté. Appuyer dessus ouvre les réglages Fournisseurs, et si Lead n’a pas encore de modèle, le premier modèle choisi lui est aussitôt appliqué.
- Sur PC et téléphone, envoyer un message avec un modèle indisponible ouvre désormais le sélecteur de modèle au lieu d’échouer, tout en conservant ce que vous avez saisi.
- Les messages d’une autre session ou d’un bot affichent désormais le nom de l’expéditeur sous forme d’étiquette au-dessus du message ; appuyez dessus pour ouvrir cette conversation.
- Les images et vidéos qu’un agent lance ensemble ne renvoient désormais un compte rendu qu’une seule fois lorsque tout est terminé, ce qui économise des jetons ; chacune continue d’apparaître dès qu’elle est prête.
- La compaction des conversations retient désormais davantage d’échanges précédents dans les longues discussions. Choisir un modèle plus léger comme Maintainer permet de limiter le coût de la compaction.
- Les instructions par défaut et les descriptions d’outils sont désormais plus courtes, ce qui économise des jetons dans chaque conversation.
- Dans Visualiser sur téléphone, appuyer sur une option la sélectionne désormais et appuyer à nouveau la désélectionne.
- La page d’onboarding affiche désormais ChatGPT, Claude, Antigravity et Grok en premier et replie les autres. Dès qu’un fournisseur est connecté, vous pouvez y choisir directement le modèle pour discuter.
- Le nettoyage automatique des worktrees prend désormais aussi en charge ceux contenant des modifications non validées ou des commits non fusionnés : il les sauvegarde d’abord et les restaure à l’identique à la réouverture de la conversation.
- Sur téléphone ou fenêtre étroite, appuyer sur « Terminé » après une étape déléguée au navigateur ramène directement à la conversation.
- Sur la carte de confirmation d’un texte qu’un bot s’apprête à envoyer via le navigateur, un contenu trop long indique désormais combien de caractères sont masqués.
- Les bots peuvent désormais répondre ou reposer une question au bot qui leur a confié la tâche, et la Limite de relais entre bots par défaut passe de 3 à 10. La valeur que vous avez choisie reste inchangée (#553).

### Corrections de bugs

- Mise à jour d’Electron pour corriger une faille de sécurité connue lors de l’analyse JSON (CVE-2026-143945).
- Correction de la fermeture inopinée de Mixdog lorsqu’une page comme une fenêtre de connexion se fermait pendant qu’un agent utilisait le navigateur de l’application (#676).
- Correction des projets situés sur un lecteur réseau mappé comme `P:` qui étaient enregistrés avec leur chemin `\\server`, les rendant introuvables par la suite et faisant échouer les builds (#713).
- Correction des redémarrages ou plantages en cours de travail qui faisaient perdre les rapports d’agents ou de tâches en arrière-plan et empêchaient les réponses en attente d’une commande de reprendre ; les réponses interrompues indiquent désormais le point de coupure et les rapports sont livrés après redémarrage.
- Correction de la position de lecture qui sautait à l’ouverture d’une discussion, au repliement d’appels d’outils, au chargement d’images ou pendant la diffusion d’une réponse.
- Correction des refus liés aux limites de débit provoquant des erreurs répétées ou erronées ou bloquant d’autres modèles ; le compte ou le modèle concerné se met désormais en pause jusqu’à la réinitialisation de la limite.
- Correction des réponses d’Antigravity qui échouaient lorsqu’un message était envoyé pendant son travail.
- Correction du terminal d’une conversation qui s’ouvrait dans un autre dossier que son dossier de travail.
- Correction de la vue du navigateur du PC sur votre téléphone qui passait de la vidéo à des images fixes ou affichait la page précédente.
- Correction des menus déroulants et boutons de menu sur téléphone qui s’ouvraient en commençant à défiler dessus ; ils ne s’ouvrent désormais qu’au toucher (#717).
- Correction des appuis accidentels sur téléphone, tablette et PC à écran tactile qui déclenchaient des boutons masqués ou annulaient une tâche Studio en cours.
- Correction de certains forfaits manquants dans Statistiques et de certains travaux comptés deux fois.
- Correction du sélecteur de modèle qui n’affichait ou ne sélectionnait aucun modèle dans Bifurquer la session, et s’étirait sur toute la fenêtre lors du choix du modèle d’un agent.
- Correction des images refusées par Dreamina qui restaient en cours et bloquaient les suivantes ; elles échouent désormais avec le motif de Dreamina et les nouvelles requêtes patientent brièvement.
- Correction des mises à jour qui échouaient parce que l’ancienne version était encore en train de se fermer, notamment sous Linux après un changement d’heure système et sur les serveurs distants chargés.
- Correction des bandeaux au-dessus de la zone de saisie sur téléphone, comme la limite d’utilisation, qui flottaient avec un écart au lieu d’y être collés.
- Correction des messages envoyés pendant qu’un agent travaillait qui n’étaient pas enregistrés en mémoire, ainsi que des conversations compactées ou interrompues absentes de la recherche de conversations.
- Correction des instructions modifiées en cours de conversation qui ne prenaient pas effet dans cette conversation.
- Correction des pages du panneau latéral qui volaient le focus à la zone de saisie.
- Correction du remplacement de texte par un agent dans les gros documents ou feuilles de calcul qui prenait plusieurs minutes.
- Correction des cartes de confirmation d’e-mail qui n’affichaient pas Copie cachée (Cci), et de Maj+clic pour désélectionner une plage dans le nettoyage du stockage qui sélectionnait cette plage à la place (#722).
- Correction de la suppression de pages PDF, du remplacement de texte dans Word ou Excel et de l’exportation PDF avec LibreOffice qui pouvaient altérer d’autres contenus ou fichiers (#722).
- Correction de `mixdog exec` qui restait ouvert jusqu’à une heure après sa réponse lorsqu’un serveur qu’il avait démarré tournait encore ; il se termine désormais aussitôt tout en laissant le serveur actif.
- Correction des programmes ouverts par Mixdog qui se fermaient tout seuls quelques minutes plus tard sous Windows, ou lorsque Mixdog se fermait ou se mettait à jour sous Windows et Linux (#726).
- Correction des programmes lancés par une commande terminée qui se fermaient et des serveurs laissés ouverts par un agent qui s’arrêtaient lors de leur prochaine sortie lorsque Mixdog se fermait ou se mettait à jour ; les commandes encore en cours restent arrêtées comme avant.
- Correction de la fenêtre PC ou du téléphone qui se déconnectait sans cesse lorsque plusieurs cartes d’approbation attendaient.
- Correction de la perte de compaction d’une conversation lorsque l’enregistrement échouait brièvement au même moment.
- Correction de `mixdog exec` qui laissait parfois des dossiers temporaires derrière lui.
- Correction de la saisie, du défilement et de l’ouverture de discussions dans l’application de bureau qui ralentissaient peu à peu après une longue utilisation ou après avoir parcouru de nombreuses images Studio.
- Correction de la fenêtre de l’application de bureau qui devenait soudainement blanche et se rechargeait après de nombreux passages entre des conversations ayant une page Visualiser ouverte.
- Correction d’une planification ou d’un webhook démarrant pendant la réponse d’un bot qui affichait un texte interne au-dessus de la zone de saisie ; il apparaît désormais sous son propre nom et s’arrête aussitôt lorsqu’on l’annule.
- Correction d’une planification ou d’un webhook en attente qui s’exécutait avec des autorisations plus larges que prévu après un redémarrage de l’application.
- Correction d’un bot en cours de travail qui restait bloqué à la Limite de relais entre bots même après votre réponse dans la conversation d’origine ; votre réponse lui permet désormais de continuer (#728).
- Correction d’un bot qui ne recevait jamais le résultat en retour lorsqu’une planification ou un webhook lui faisait confier une tâche à un autre bot (#529).
- Correction de l’approbation ou de la fusion dans l’onglet Pull requests qui pouvait s’appliquer à des commits plus récents que ceux affichés à l’écran.
- Correction de la fermeture d’un onglet de fichier non ouvert depuis le redémarrage qui se fermait sans demander pour les modifications non enregistrées ou n’enregistrait pas en cliquant sur « Enregistrer ».
- Correction de la perte du texte saisi sur une carte ou de la position de lecture lors du passage entre conversations ou volets divisés.

## v1.5.10 - 2026-12-28

<!-- release banner
title: Votre zone de saisie sur mesure
text: Affichez uniquement les boutons et infos que vous utilisez le plus.
picture: drawn:composer
alt: La puce Utilisation glissée dans la zone de saisie
open: settings:composer

title: Panneaux modulables
text: Gardez des panneaux comme Fichiers et Utilisation sous les yeux en même temps.
picture: drawn:panels
alt: Le panneau Terminal glissé sous le panneau Fichiers
open: panel:files

title: Mode fenêtre séparée
text: Ouvrez une discussion ou un terminal dans sa propre fenêtre, même sur un autre écran.
picture: drawn:windows
alt: Un onglet de conversation glissé hors de la fenêtre principale vers sa propre fenêtre
open: window:conversation
-->

Cette version vous permet de personnaliser la zone de saisie et le menu de gauche sur PC et téléphone, d’ouvrir des discussions et des outils en mode fenêtre séparée et de replier l’utilisation des outils sur une seule ligne au-dessus de la réponse.

### Nouvelles fonctionnalités

- **Affichage des réponses** — Ajout du choix entre « Complet » (par défaut) et « Concis » dans Réglages → Général → Affichage des réponses. Le mode Complet garde une ligne de travail au-dessus de chaque texte ; le mode Concis affiche une seule ligne au-dessus du texte le plus récent indiquant ce qui se passe en ce moment. Cliquez sur une ligne pour ouvrir le travail qu’elle contient.
- **Affichage du raisonnement** — Ajout de la lecture du raisonnement d’un modèle lorsque son fournisseur le partage. Pendant que le modèle réfléchit, sa ligne l’indique avec le temps écoulé ; cliquez dessus pour lire le raisonnement.
- **Stockage** — Ajout de Réglages → Stockage pour voir ce qui occupe de l’espace, prévisualiser ce qui sera supprimé et effacer les éléments un par un ou via « Tout nettoyer ». Les nouveaux téléchargements et la génération d’images ou de vidéos se mettent également en pause lorsque l’espace disque disponible devient faible.
- **Statistiques** — Ajout de la fenêtre Statistiques pour comparer les modèles, abonnements et extensions utilisés par la communauté, ainsi que les performances des modèles sur une journée ou dans le temps. Elle s’ouvre aux personnes qui choisissent de participer via une fenêtre contextuelle affichée une seule fois ; participer inclut vos 30 derniers jours. Seuls des chiffres d’utilisation sont collectés — jamais de données personnelles ni le contenu des discussions, du code ou des fichiers — et les chiffres de tous sont cumulés pour l’application et une page web publique. Vous pouvez désactiver cette option dans Réglages → Général à tout moment ; le nombre de connexions et la version de l’application sont comptabilisés que vous participiez ou non.
- **Disposition de la zone de saisie** — Ajout de dispositions distinctes pour la zone de saisie sur PC et téléphone, ainsi que pour « Nouvelle tâche » et les discussions. Dans Réglages → Zone de saisie, choisissez parmi Utilisation, Contexte, Heure, Projet, Autres conversations, PR, Résultats, Planifications et Studio ; chaque élément s’ouvre juste au-dessus de la zone de saisie.
- **Mode fenêtre séparée** — Ajout de fenêtres séparées pour les discussions, le terminal, le navigateur, Visualiser, Studio et Réglages, même sur un autre écran. Faites glisser un onglet ou le titre d’un panneau vers l’extérieur pour l’ouvrir et vers l’intérieur pour le ramener ; fermer la fenêtre d’un terminal détaché met fin à ce terminal (#420).
- **Panneaux modulables** — Ajout de l’empilement, de la réorganisation et du détachement de panneaux comme Fichiers et Utilisation entre panneaux latéraux et volets scindés en faisant glisser leurs icônes ou leurs titres.
- **Disposition du menu de gauche** — Ajout de la possibilité de faire glisser les éléments du menu de gauche de l’écran principal ainsi que « Utilisation », sur PC comme sur téléphone, pour les réorganiser, les masquer sous « Plus » et les ressortir. L’option « Rétablir la disposition par défaut » du menu « Plus » permet de revenir à la disposition d’origine.
- **Documents Hangul** — Ajout de la lecture, du remplissage de champs et de cellules de tableau, de la modification de texte et de l’enregistrement de fichiers `.hwp` et `.hwpx`. Les copies de distribution sont en lecture seule ; les fichiers protégés par mot de passe ou DRM ne sont pas pris en charge (#463, #391).
- **Ouverture des liens de fichiers** — Ajout du choix d’ouvrir les liens de fichiers dans Mixdog ou dans votre application par défaut. Choisissez une fois et les liens suivants s’y ouvrent directement ; les fichiers susceptibles d’exécuter du code demandent toujours confirmation.
- **Fichiers volumineux et médias** — Ajout de la lecture par morceaux des PDF de plus de 10 pages, des gros fichiers texte et des archives ZIP selon les besoins du modèle. Les modèles compatibles acceptent aussi l’audio et la vidéo de moins de 20 Mo, et les téléphones peuvent désormais envoyer tous les types de fichiers qu’un PC peut envoyer (#538, #354).
- **Créer une branche depuis un message** — Ajout de la création d’une nouvelle session à partir de n’importe quel message via « Créer une branche à partir d’ici », hors discussions avec des bots et salons (#685, #698, thanks @aerosmissive-design).
- **Citer et copier** — Ajout des options « Citer » et « Copier sans mise en forme » dans le menu du message pour citer une réponse entière ou copier du texte brut.
- **Raisonnement automatique** — Ajout de l’évaluation de la difficulté d’une demande à l’aide d’un modèle connecté ou de votre propre adresse API comme Modèle d’évaluation (#489).
- **Discussions de bot inactives** — Ajout du résumé anticipé des discussions de bot au repos avant votre prochaine réponse via « Compacter à l’avance au repos » dans Réglages → Bots, activé par défaut.
- **Supprimer des PC enregistrés** — Ajout de « Oublier » pour retirer des PC enregistrés de la liste des PC sur téléphone. Android masque les notifications des PC oubliés ; l’iPhone les laisse silencieuses et vides dans le Centre de notifications (#687).

### Modifications

- Lorsqu’une commande de terminal attend une saisie (telle que `sudo`, un mot de passe ou `y/n`), une carte s’affiche désormais au-dessus de la zone de saisie en expliquant quoi saisir et pourquoi afin que vous puissiez répondre aussitôt. S’il n’est pas certain qu’une saisie soit attendue, une notification apparaît d’abord au-dessus de la zone de saisie et vous pouvez cliquer dessus pour répondre.
- Les mises à jour contenant de nouvelles fonctionnalités ouvrent désormais une fois une petite fenêtre contextuelle présentant les nouveautés clés.
- Les fenêtres contextuelles, champs de saisie, cases à cocher et boutons partagent désormais une apparence uniforme sur PC et téléphone.
- Les lignes, cartes et listes de commandes affichent désormais dans votre langue ce que fait chaque commande au lieu de la commande brute. Les demandes d’approbation continuent d’afficher la commande d’origine.
- Les cartes d’approbation formulent désormais leur demande en termes simples et affichent d’abord la commande ou le contenu. À côté de « Refuser » et « Autoriser une fois », un seul bouton au maximum propose une autorisation durable selon la demande, comme « Autoriser pour cette conversation », et aucune action irréversible n’est mise en avant.
- Les sessions sur PC s’ouvrent désormais par défaut en « Onglet unique » pour économiser de la mémoire ; revenez à « Plusieurs onglets » dans Réglages → Affichage → Onglets de session.
- Les discussions rouvertes chargent d’abord les messages visibles, et l’application téléphone affiche immédiatement votre dernière discussion locale chiffrée ainsi que la liste des discussions pendant la connexion à votre PC.
- Pour les commandes longues, l’agent vérifie périodiquement leur avancement et reste silencieux lorsqu’il n’y a rien à signaler. La liste d’arrière-plan n’affiche les commandes qu’après 5 secondes. Lorsqu’une commande en arrière-plan ou un agent se termine, son résultat est résumé brièvement une seule fois dans la discussion pour consommer moins de quota.
- Les longues sorties de commandes, les résultats de recherche volumineux et les anciennes images ont été ajustés pour consommer moins de votre quota tout en conservant les erreurs et les totaux finaux.
- Après la compaction d’une discussion, les fichiers et compétences sur lesquels vous travailliez sont rechargés automatiquement afin de poursuivre sans relire les mêmes contenus. Le délai d’attente pour résumer les longues discussions passe aussi à 10 minutes maximum afin de limiter les interruptions pendant la compaction.
- Les longues discussions continuent désormais de fonctionner pendant la rédaction de leur résumé, au lieu de s’interrompre pour l’attendre. Une discussion proche de la propre limite du modèle peut toutefois encore patienter brièvement.
- Dans Contexte, les chiffres de jetons par section restent plus proches de l’utilisation réelle lorsque c’est pris en charge et n’affichent plus de symbole d’approximation devant les nombres ; l’espacement et le bas de la fenêtre Contexte ont également été affinés.
- Les montants calculés au tarif catalogue sont désormais uniformément libellés « Valeur API » dans toute l’application.
- La liste Utilisation et Réglages → Fournisseurs partagent désormais un même ordre personnalisé des fournisseurs ; faites glisser le nom des fournisseurs pour les réorganiser.
- La sélection automatique des compétences lit désormais jusqu’à 250 caractères de la description de chaque compétence au lieu de 100 (#570).
- Studio sur téléphone adopte désormais la disposition d’une discussion, avec les outils de taille, de sélection et de nettoyage en haut, et affiche les grandes images nettes plutôt que floues.
- Le menu des branches de « Nouvelle tâche » comporte désormais une case « Nouveau worktree » qui crée un worktree au nom lisible en deux mots — partagé par la discussion et ses agents — uniquement si elle est cochée ou demandée, tout en repliant les worktrees inutilisés.
- Le nettoyage des worktrees se base désormais sur la dernière utilisation du dossier, supprime plusieurs worktrees à la fois dans Réglages → Worktrees et ignore ceux qui sont encore utilisés.
- Les réponses en cours de diffusion glissent désormais vers le haut en douceur avec une apparition progressive des nouveaux mots, les animations répétées comme les indicateurs de chargement tournent avec fluidité et les lignes d’outils s’ouvrent et se referment d’un seul mouvement.
- Les messages affichent désormais leur heure d’envoi à côté de leurs boutons au survol, et en permanence sur téléphone.

### Corrections de bugs

- Correction de la saisie dans la zone de saisie qui paraissait lente en vue scindée et pendant qu’une réponse était en cours, y compris avec la saisie en coréen et en japonais.
- Correction des étapes terminées qui n’étaient pas cochées au fur et à mesure dans la liste « À faire » lors d’un long travail et des étapes terminées par un agent pouvant être signalées comme non faites ; la liste suit désormais l’avancement réel.
- Correction de l’indicateur de fin d’agent qui disparaissait puis réapparaissait.
- Correction de l’impossibilité d’ouvrir Visualiser après que l’application a fonctionné longtemps.
- Correction de souvenirs de discussions supprimées qui persistaient, de valeurs sensibles apparaissant dans la sortie et de comportements incohérents lors d’éditions répétées de documents ou avec des onglets de terminal partagés (#702).
- Correction de la fermeture ou de la mise à jour de l’application qui supprimait les messages en attente dans la file et mettait en pause un objectif actif ; les deux reprennent désormais après le redémarrage (#705).
- Correction des messages renvoyés dans la zone de saisie qui perdaient les pièces jointes portant le même nom ou mêlaient des détails d’image au texte.
- Correction du panneau Modifications qui, dans les longues discussions, affichait « Ce fichier est trop volumineux pour être affiché ici. » même pour de petits fichiers tout juste modifiés.
- Correction d’une entrée 0.0% qui apparaissait brièvement puis disparaissait dans la liste Contexte en laissant un espace vide.
- Correction des éléments créés, modifiés ou supprimés dans Bots, Projets, Planifications, Webhooks ou Compétences sur téléphone qui n’apparaissaient pas sur PC (et inversement) avant de rouvrir la vue ; les changements apparaissent désormais aussitôt.
- Correction des listes déroulantes du navigateur intégré impossibles à ouvrir ou à sélectionner, des adresses `localhost` et IP saisies dans la barre d’adresse qui échouaient car elles s’ouvraient en `https`, ainsi que de l’écran du téléphone qui saccadait sur une connexion lente ou gardait la page précédente après un changement d’onglet.
- Correction des discussions qui s’arrêtaient sur une erreur après un changement de fournisseur, de compte ou de modèle en cours de conversation.
- Correction des clés OpenAI API d’organisations non vérifiées qui échouaient sur les modèles de raisonnement, et des fournisseurs personnalisés utilisant le point de terminaison compatible OpenAI de Google qui échouaient dès qu’un modèle Gemini utilisait un outil.
- Correction du calcul erroné de certains montants de Valeur API, notamment les recherches web, l’entrée audio, le mode rapide, les longues requêtes Grok Fast et les images créées avec un abonnement ChatGPT. Les montants passés dont l’historique révèle une erreur, comme des recherches web comptées deux fois ou un tarif incorrect, sont également corrigés en une fois.
- Correction des touches du terminal illisibles dans le thème clair sur téléphone et du thème sombre qui ne s’appliquait pas à la zone de saisie mobile.
- Correction de la position de lecture qui sautait au redimensionnement de la fenêtre, à l’envoi d’un message, au démarrage ou à la fin d’un outil ou à la fin d’un tour, et du texte qui continuait de défiler après un léger défilement vers le haut pendant une réponse.
- Correction du côté droit de la liste des sessions coupé dans une fenêtre étroite.
- Correction de Google Antigravity qui bloquait les modèles Gemini jusqu’à plusieurs jours après le renouvellement du quota d’utilisation (#700).
- Correction de « Nouvelle tâche » qui rejetait le premier message comme si aucun modèle n’était sélectionné alors qu’un modèle était affiché sans Modèle principal enregistré.
- Correction de Claude Opus 5.6 proposant un mode rapide non pris en charge ; les requêtes refusées en mode rapide sont désormais relancées à vitesse standard (#696).
- Correction des espaces vides à la place de la branche ou des fichiers au-dessus de la zone de saisie mobile au retour dans l’application ; les lectures interrompues par une coupure de connexion réessaient désormais au lieu d’afficher une erreur.
- Correction de Visualiser sur téléphone qui ne s’ouvrait pas pendant que le PC calculait les modifications, recouvrait un autre panneau latéral ouvert à la fin d’une réponse, ou n’affichait ni image ni version sur la carte Visualiser dans les discussions mobiles.
- Correction de l’impossibilité de modifier « Vue Markdown par défaut » dans Réglages → Général sur téléphone.
- Correction du terminal affiché tout en bas qui remontait lors d’un redimensionnement ou d’un changement de zoom, et du texte saisi qui chevauchait le chemin du dossier en début de ligne sous Windows après avoir déplacé un terminal vers un emplacement plus étroit ou redimensionné sa largeur.
- Correction de plantages sous Windows après un traitement prolongé d’images (#699) et de l’arrêt du processus en arrière-plan lorsque Windows refuse de la mémoire pour un nouveau thread.
- Correction d’un plantage au démarrage sur macOS 15 dans le processus en arrière-plan et des réponses ignorant la langue préférée de macOS, y compris au lancement depuis le Dock (#695).
- Correction de Planifications qui n’affichait pas la prochaine heure d’exécution d’une planification tout juste enregistrée, des horaires de commit dans l’historique de Contrôle de code source qui apparaissaient toujours en anglais, et des particules coréennes ne correspondant pas à la prononciation du nom anglais qui les précède.
- Correction des commandes `gh api` en lecture seule redirigées vers un autre programme qui demandaient une approbation de suppression (#697).
- Correction des documents Word créés à partir de HTML qui laissaient un PDF de vérification dans le même dossier, et des documents modifiés enregistrés sous un autre nom qui y laissaient une copie de travail (#338).
- Correction des agents travaillant dans une copie séparée du projet qui ne démarraient pas lorsque ses dépendances ne pouvaient pas être installées.
- Correction des agents terminés qui empêchaient encore la suppression d’un worktree.
- Correction du pointeur de la souris qui saccadait lorsque Computer Use était activé et que le processeur était saturé.
- Correction du taux de succès du cache qui affichait 100 % alors qu’une partie du prompt ne provenait pas du cache.
- Correction d’une réponse déjà terminée qui était redemandée, ou se terminait par un point isolé, après l’arrivée d’un résultat en arrière-plan.
- Correction des modèles masqués dans Gestion des modèles qui apparaissaient encore dans les sélecteurs de modèle du panneau Workflows (#710, thanks @Clyde0909).
- Correction de l’approbation suivante qui était annulée avec une ancienne erreur de stockage alors que le stockage s’était rétabli (#707, thanks @22nsuk).

## v1.5.9 - 2026-12-24

Cette version vous permet de vous connecter aux sites web dans l’application pendant qu’un agent travaille, garde les discussions et les panneaux stables à l’arrivée du contenu et ouvre les grandes pages sur téléphone en une seconde environ.

### Nouvelles fonctionnalités

- **Connexion dans l’application** — Ajout de la connexion depuis le panneau navigateur de l’application lorsqu’un agent le demande : connectez-vous sur la page et appuyez sur « Terminé » pour continuer, choisissez un compte enregistré ou saisissez-le dans la carte, ou terminez depuis un téléphone ou pour un PC connecté à distance (#680).
- **Liste des messages** — Ajout d’une liste de vos messages à côté des discussions sur ordinateur. Cliquez sur un message pour y accéder directement, ou appuyez sur `Alt+Up`/`Alt+Down` (`Cmd+Option+Up`/`Cmd+Option+Down` sur macOS) (#600).
- **Nommer les nouvelles tâches** — Ajout de la possibilité de nommer une « Nouvelle tâche » avant son premier message, depuis le menu d’onglet ou l’en-tête sur ordinateur et téléphone (#671, #674, thanks @Lahai-Roi).
- **Modification du harness via Mixy** — Ajout de la possibilité de demander à Mixy de lire et modifier les instructions de Configuration du harness, ainsi que les instructions et la personnalité de Mixy (#673).
- **Listes de modèles en direct** — Ajout de l’actualisation automatique des listes de modèles afin que les nouveaux modèles apparaissent dans les sélecteurs ouverts sans redémarrer.

### Modifications

- Les sessions de tâches lancées par un bot ne renvoient plus leur résultat qu’une seule fois, une fois toutes les commandes en arrière-plan de cette demande terminées (#640, #681).
- La liste de tâches ne contient désormais que les étapes nécessaires à la demande en cours, jusqu’à 12 au maximum.
- La création d’images, de vidéos, de voix et de musique continue même lorsque vous envoyez un autre message ; le résultat s’affiche dans la discussion dès qu’il est prêt.
- Sur téléphone, les grandes pages et les visualisations affichent d’abord leur début pendant que le reste se charge (5 Mo à 4 Mbit/s : ~0.5 s au lieu de 9 s).
- L’application téléphone ouvre immédiatement sa page enregistrée, affiche la discussion avant la liste des discussions et charge moins de fichiers pour le premier écran.
- L’application téléphone ne passe à une nouvelle version que lorsque vous appuyez sur « Mettre à jour », au lieu de se recharger toute seule.
- L’affichage de l’écran du PC ou du navigateur intégré depuis un téléphone reste à jour sur les connexions lentes et s’arrête dès que vous quittez la vue.
- Sur téléphone, les approbations, la saisie et « Arrêter » restent réactifs pendant le transfert de fichiers volumineux.
- L’affichage se redessine moins souvent lors des réponses longues, de la saisie, du changement de discussion et du déplacement des séparateurs pour un rendu plus fluide.
- Les exécutions multi-agents consomment moins de temps processeur et évitent de redessiner chaque seconde des discussions longues entières ou les listes d’agents et de commandes.
- Après 30 secondes sans réponse, l’état de la discussion affiche désormais « Réflexion toujours en cours » au lieu de « Pas de nouvelle réponse ».
- Les réponses sans outil n’affichent plus que l’heure et « Copier ». Les cadres d’arrière-plan des boutons d’icônes ont également été supprimés dans les cartes d’objectifs, l’appairage du téléphone, les ports du serveur et Studio.
- Lorsque « Connexion automatique » est désactivée, les agents demandent d’abord au lieu d’utiliser seuls les comptes enregistrés.
- L’importation automatique depuis Chrome n’écrase plus les connexions effectuées dans l’application.
- « Accès au PC », qui gère les invites d’administrateur depuis un téléphone, ne peut plus être activé pour la première fois. Les PC sur lesquels il est déjà activé continuent de fonctionner.
- Le panneau « Utilisation » affiche désormais le compte en cours d’utilisation en premier (#686).
- Les connexions depuis un téléphone qui démarrent via un serveur relais basculent désormais automatiquement vers une connexion directe dès qu’elle est disponible.
- Studio compte désormais les tâches simultanées par fournisseur : jusqu’à 10 sur Dreamina, 8 sur OpenAI, Gemini, xAI et NanoGPT, et 4 sur les autres.
- Dans les discussions avec un bot, « Copier », « Annuler », « Envoyer maintenant » et l’heure tiennent désormais sur une seule ligne sous un message envoyé, et le nom de l’appareil émetteur n’apparaît plus dans aucune discussion.
- Les discussions ne redessinent désormais que les lignes qui changent pendant l’arrivée d’une réponse ou l’exécution d’un outil, ce qui allège les longues discussions dans l’application.
- Les visualisations animées sont désormais dessinées séparément de la fenêtre de l’application, afin que la saisie à côté ne saccade plus.

### Corrections de bugs

- Les discussions, la barre latérale, les titres d’onglets, les aperçus de fichiers, Modifications et les réglages sautaient à l’arrivée du contenu ou au redimensionnement des panneaux.
- Dans l’éditeur de fichiers, annuler puis rétablir corrompait un fichier après son rechargement depuis le disque avec des fins de ligne différentes.
- Le texte tremblait verticalement dans le champ de message lors de la saisie en coréen (#679).
- L’utilisation OAuth se bloquait en complétant des coûts manquants et affichait des limites de fournisseur obsolètes. Les erreurs affichent désormais un message avec « Réessayer » au lieu de rester bloquées sur le chargement.
- Le PC se mettait en veille pendant une tâche en cours et la barre des tâches ne clignotait pas à la fin d’une réponse en arrière-plan.
- Le navigateur intégré figeait l’application sur les pages produisant une sortie console sans fin et la faisait planter à la fermeture d’un onglet ou d’une fenêtre contextuelle (#672, #676).
- Dans la barre de titre macOS, le sélecteur d’hôte passait derrière les boutons de fenêtre (#677).
- Les téléphones pliables dépliés restaient en disposition téléphone et perdaient la barre latérale enregistrée (#670).
- Des notifications en double apparaissaient lorsqu’une tâche terminait une demande provenant d’une autre session (#675).
- Les messages d’avancement rédigés entre les appels d’outils sur Claude Opus 5.5 et 5.6, ainsi que les réponses aux messages envoyés pendant que Mixdog travaillait, restaient masqués au lieu d’apparaître dans la discussion. Ils restent désormais visibles pendant le tour, après, à la réouverture de la discussion et lors de la copie d’une réponse.
- Les modèles mentionnaient de façon répétée dans leurs réponses le rappel automatique concernant la liste de tâches pendant qu’ils travaillaient.
- Les agents externes (ACP) se bloquaient sur un message envoyé en fin de tour et fermaient les cartes d’outils sans les enregistrer (#670).
- Les commandes `gh` permettant de commenter, réviser, fusionner ou supprimer sur GitHub contournaient les contrôles d’approbation, même entourées de guillemets ou de caractères d’échappement (#670).
- L’enregistrement et la recherche dans la mémoire expiraient lorsque le modèle de mémoire local était occupé.
- Un nom de discussion défini pendant sa première réponse était écrasé par le titre automatique (#670).
- Le compactage appliquait un résumé obsolète après le début d’un nouveau tour ou échouait sur un message très volumineux (#670).
- Le passage à un modèle de secours se bloquait lorsqu’un compte n’avait plus de quota et qu’un autre était déconnecté (#670).
- L’annulation d’une commande en arrière-plan apparaissait comme confirmée avant que la commande ne soit réellement terminée (#670).
- Sur un PC chargé, les appels d’outils MCP expiraient même après réception de la réponse.
- Les objectifs s’arrêtaient au lieu de progresser lorsqu’une commande en arrière-plan se terminait après une annulation.
- Les graphiques et diagrammes apparaissaient vides dans les onglets « Visualiser » sur téléphone, et les pages intégrées dans une autre page affichaient « Unauthorized. ».
- Une ancienne version de l’application téléphone restait bloquée sur son écran de chargement.
- Le retour dans l’application téléphone chargeait lentement ou relançait la connexion pendant la mise à jour ; elle ne récupère désormais que le dernier état et l’affiche bien plus vite.
- L’application de bureau se figeait brièvement lorsque le disque était lent.
- « En attente d’agents » comptait les relances comme des agents supplémentaires ou persistait après un redémarrage. Les libellés d’état d’agent qui passaient à la ligne et la barre de défilement clignotante du sélecteur de modèle ont aussi été corrigés.
- Antigravity remplissait le disque avec un nouveau fichier de session à chaque lecture de sa liste de modèles ; les fichiers restants sont nettoyés en arrière-plan (#682).
- Des modèles courants tels que GPT-6-Luna et GPT-6.1-Terra manquaient dans la liste de modèles OpenAI API une fois leurs versions Healthcare publiées (#683).
- Le processus en arrière-plan s’arrêtait et interrompait toutes les tâches en cours lorsque le disque était plein. Si l’espace vient à manquer pendant l’enregistrement, un fichier ouvert dans l’éditeur ou une visualisation en cours de restauration conserve son contenu précédent au lieu d’être endommagé.
- La fenêtre « Récupération nécessaire » apparaissait alors que l’application fonctionnait normalement lorsqu’une page dans « Visualiser » était lente.
- Les boutons « Annuler » et « Envoyer maintenant » étaient mal alignés sous les messages en attente. La barre latérale sur téléphone saccadait également à la fermeture.
- Correction d’une faille qui pouvait permettre de lire des mots de passe enregistrés depuis un chemin extérieur à l’application.
- Google refusait la connexion dans le navigateur intégré.
- Certains identifiants étaient omis lors de l’importation depuis Chrome. Après la mise à jour, appuyez une fois sur « Importer ».
- Les connexions enregistrées étaient introuvables pour les adresses commençant par `www.`.
- Les icônes de sites tels que Google, Naver et Notion étaient manquantes.
- Les images d’aperçu des pages web et des visualisations apparaissaient vides.
- Sur Android, le premier appui juste après l’ouverture d’un panneau latéral était ignoré.
- « Annulation non confirmée » restait affiché après l’annulation d’un agent (#684).
- Les boutons latéraux de la souris pressés en dehors de la fenêtre changeaient de discussion.
- Les pages de visualisation masquées consommaient de la mémoire et des ressources du PC ; elles se déchargent désormais après environ 10 secondes et reviennent au même endroit en conservant le texte saisi.
- Un agent pouvait ignorer les fichiers modifiés dans le dépôt au démarrage d’une nouvelle discussion.
- Dans l’application iPhone, appuyer sur une notification n’ouvrait pas sa discussion, et ses boutons « Autoriser » et « Refuser » ne faisaient rien.
- Le compactage automatique se désactivait de lui-même lors de longues tâches de lecture et de recherche sans modification de fichiers.
- Dans Utilisation, la valeur estimée de 1 % d’un forfait et le total converti qui en découle pouvaient être beaucoup trop bas après une petite étape isolée ; les deux reposent désormais sur l’utilisation de toute la période.
- `mixdog exec` se terminait sur la réponse précédente au lieu d’attendre la fin d’une commande en arrière-plan ; la réponse suivante devient désormais la réponse finale.
- Les chemins Windows dans les réponses (comme `C:\Users\me\.config`) perdaient des barres obliques inverses ou ne s’ouvraient pas au clic, y compris pour les dossiers contenant des espaces.
- Par mesure de sécurité, les adresses de dossiers partagés (comme `\\server\share`) figurant dans les réponses ne sont plus contactées automatiquement ; elles ne s’ouvrent que lorsque vous cliquez dessus.
- Avec un habillage clair sur un thème sombre, les liens, le code, l’état et les compteurs de lignes modifiées étaient difficiles à lire. Les étiquettes « Nouveau » et de version sur les aperçus sont désormais lisibles elles aussi.
- Les avis d’avertissement et d’erreur manquaient d’un fond sur une image d’habillage. Avec un thème clair, l’image d’habillage apparaît désormais aussi sur Windows 10, les anciennes versions de Windows 11, macOS et Linux.
- La dictée vocale dans l’application Android ne coupe plus la fin de l’enregistrement. L’enregistrement démarre désormais dès que le doigt touche le bouton afin que le premier mot soit moins souvent coupé, la musique se met en pause pendant l’enregistrement et, si un appel arrive ou que vous quittez l’application, ce qui a déjà été dit reste transcrit.
- Dans une fenêtre étroite ou sur téléphone, la liste des commandes en cours au-dessus du champ de message renvoyait les commandes longues sur deux lignes jusqu’à coller les éléments voisins ; chaque commande tient désormais sur une seule ligne.
- Lors du compactage d’une discussion, en particulier pour les agents ayant lu de nombreux fichiers, le contenu plus ancien pouvait disparaître sans qu’un résumé soit rédigé.
- Juste après l’envoi d’un message, ou lorsqu’un rapport de sous-agent arrivait pendant la rédaction d’une réponse, la discussion montait puis redescendait.
- Un onglet Studio ouvert en arrière-plan faisait ralentir la saisie et les clics, et la création de vignettes conservait les images d’origine en mémoire.
- Le terminal devenait vide après une réinitialisation graphique ; il conserve désormais son texte et continue de fonctionner.
- `Ctrl+W` et `Ctrl+Q` fermaient la discussion affichée lorsque les onglets de session étaient réglés sur « Onglet unique ».
- Les réponses aux cartes de questions situées loin en haut d’une longue discussion apparaissaient avec du retard au lieu de s’afficher immédiatement.
- Les lignes de passation entre agents apparaissaient au mauvais endroit après l’envoi d’un message pendant qu’un agent travaillait.
- Les tâches Dreamina échouaient lorsque le téléchargement d’une image terminée échouait ; elles la récupèrent désormais à nouveau sans nouvelle facturation, indiquent pourquoi une tâche a été refusée et gèrent l’annulation par lot.
- La discussion s’affaissait d’un coup lorsqu’une réponse se terminait ou était arrêtée, ou lorsqu’un bot enchaînait avec un autre message.
- Les lignes d’outils disparaissaient puis réapparaissaient, faisant sauter la discussion.
- Le compteur dans les lignes d’outils tremblait verticalement à chaque exécution d’un outil.
- Les liens, tableaux et blocs de code redevenaient brièvement du texte brut pendant l’arrivée d’une réponse.
- L’application marquait une courte pause à l’ouverture d’une discussion contenant une longue réponse.
- Une page de connexion restait inchangée après l’importation des identifiants depuis Chrome ; elle rouvre désormais la page vers laquelle vous alliez.
- Les terminaux et les commandes ne démarraient pas sous Windows lorsque PowerShell 7 du Microsoft Store était déjà en cours d’exécution (#689).
- L’objectif se mettait en pause lorsqu’un message en attente était envoyé avec « Envoyer maintenant » pendant une tâche (#691).
- Une session qui attendait un agent restait à l’arrêt au lieu de reprendre son travail une fois celui-ci terminé (#688).

## v1.5.8 - 2026-12-20

Le harness d’agents amélioré de Mixdog permet de personnaliser tous ses prompts dans Réglages et réutilise davantage de texte en cache pour augmenter le taux de succès du cache de prompt.

### Nouvelles fonctionnalités

- **Prompt système** — Ajout de Réglages › Configuration du harness pour modifier et réorganiser les règles système, ajouter ou supprimer les vôtres, choisir la langue de réponse et prévisualiser le prompt complet.
- **Instructions par rôle** — Ajout d’éditeurs pour les règles du Lead et des bots et celles des sous-agents. Les prompts de Style de sortie et Mode de délégation sont aussi modifiables.
- **Instructions du modèle** — Ajout de règles par fournisseur, modèle, rôle et langue de réponse, avec un aperçu des modèles concernés.
- **Utilisation des outils** — Ajout d’interrupteurs par outil dans Configuration du harness. Pour les nouvelles discussions, choisissez par type de session les outils à charger immédiatement ou à la demande.
- **Compaction en arrière-plan** — Ajout d’une option dans Réglages › Contexte › Compactage. Activée par défaut, elle prépare un résumé avant que la conversation n’atteigne sa limite.
- **Limites affichées** — Ajout d’un menu au panneau Utilisation de la barre latérale pour masquer certaines limites de chaque fournisseur (#644).

### Modifications

- Les sous-agents Codex ayant le même rôle dans une conversation peuvent réutiliser le même préfixe de prompt en cache.
- La sélection automatique conserve le modèle de secours opérationnel tant que son cache de prompt reste utilisable, même après le renouvellement du quota du modèle principal.
- Le compactage réutilise les prompts en cache pour les résumés en arrière-plan, conserve les demandes récentes et les résultats des vérifications, sans notification supplémentaire dans la discussion.
- Dans Workflows, vous pouvez modifier les instructions et la personnalité des agents intégrés en plus de leur modèle. Pour les fichiers d’instructions du projet ou du dossier personnel, ouvrez Réglages › Façon de travailler.
- La configuration initiale propose d’installer Git si nécessaire et affiche « Vérification… » au lieu de « Connecté » jusqu’à la lecture des identifiants de chaque fournisseur.
- La dictée utilise votre langue et la détection vocale de Silero pour distinguer les réponses courtes du bruit ambiant. Sur Android, elle importe correctement les enregistrements WAV.
- La suggestion du prochain message disparaît à la saisie et revient quand vous videz le champ. Sur téléphone, balayez le champ vers la droite pour l’accepter.
- Les suggestions tiennent sur une ligne, sans badge `Tab`. Aucune suggestion en début de conversation ni après un échec ou une interruption. Mixdog écarte questions, compliments et propositions trop longues.
- « Confirmer les réponses aux questions » et « Suggérer le prochain message » se trouvent désormais dans Réglages › Général au lieu de Réglages › Affichage.
- « Réflexion » disparaît pendant l’exécution d’un outil ou l’affichage d’un autre état. Le temps et les tokens apparaissent après deux secondes ; le temps de travail exclut l’attente de réponses ou d’approbations.
- L’estimation des tokens en direct inclut texte, arguments des outils et raisonnement, sans recompter les réponses régénérées. Elle ne diminue pas en cours de réponse et revient à zéro après compactage.
- Pour économiser la mémoire quand de nombreuses discussions sont ouvertes, Mixdog décharge la plupart des discussions masquées après environ une minute au lieu de dix.
- Mixdog écrit moins sur disque : listes de discussions et cookies inchangés ignorés, mises à jour de l’index regroupées et suivi des modifications sans copies répétées.
- Utilisation présente des tableaux simplifiés sur ordinateur et téléphone, un résumé en grille 2×2 sur téléphone et des icônes de fournisseurs rondes dans la barre latérale.
- Sur téléphone, le défilement est plus fluide sans flou d’arrière-plan. Les boutons des messages sont plus petits et les panneaux se ferment depuis le point de relâchement (#645).

### Corrections de bugs

- Doctor indiquait à tort que la base de données de mémoire arrêtée fonctionnait ou que Git manquait sans l’avoir vérifié. Le terminal signale désormais les vérifications en cours.
- Doctor ouvrait la mauvaise page de réglages pour réparer les modèles locaux. Il ouvre maintenant celle du modèle local intégré.
- La base de données de mémoire ne démarrait pas sous Arch Linux ou sur les systèmes utilisant les paramètres régionaux russes (#642, #643).
- Après un commit, un espace vide persistait ou le bouton Git disparaissait au-dessus du champ de message.
- Des appels d’outils et des messages ultérieurs s’affichaient avant le texte de réponse qui les précédait.
- Les étapes en arrière-plan terminées affichaient « Tool » au lieu de leur nom. Les outils masqués comme les questions n’affichent plus d’avis de fin, même dans les conversations existantes.
- Un arrêt prématuré de la génération pouvait couper le dernier caractère du titre d’une conversation. Mixdog essaie maintenant le modèle configuré suivant.
- Sur téléphone, après une reconnexion ou un retour au premier plan, les réponses se rejouaient ou la position de lecture se perdait. La conversation s’actualise désormais en une fois.
- Dans les réponses longues, Rechercher laissait les résultats hors champ. Le texte trouvé est désormais centré (#648).
- La capture d’écran se poursuivait sur l’ordinateur après la fin du partage d’écran à distance (#660).
- L’envoi de messages depuis le téléphone via le relais se bloquait à la reconnexion de l’ordinateur (#659).
- Antigravity ACP rejetait des appels d’outils valides après une annulation ou une reconnexion (#615, #619, thanks @oneulddu).
- Antigravity se fermait alors qu’un outil fonctionnait encore en arrière-plan (#616).
- Antigravity CLI enregistrait les jetons de connexion dans le trousseau de session macOS plutôt que dans des fichiers distincts (#617).
- À la reprise, un avis laissait croire au modèle que les agents Mixdog et les tâches en arrière-plan avaient redémarré en même temps qu’Antigravity (#620).
- Annuler ne permettait pas de retirer uniquement le message sélectionné de la file d’attente d’un agent occupé (#579, thanks @22nsuk).
- À la reprise, les sous-agents chargeaient tous les outils d’un coup au lieu de continuer à les charger à la demande (#581, thanks @jiisq).
- Après une réponse partielle, Réessayer affichait l’instruction automatique de poursuite comme si vous l’aviez envoyée.
- Les nouvelles questions et demandes d’approbation captaient le focus du clavier ou faisaient défiler la discussion jusqu’en bas pendant la lecture d’anciens messages.
- Les sessions des bots ignoraient les réglages de contexte du modèle ou les modifications de `AGENT.md` et d’autres instructions (#638, #587).
- La liste des webhooks restait vide jusqu’à l’ouverture de Projets et les tâches planifiées ou déclenchées par webhook ne renvoyaient pas leurs résultats au bot (#614, #629).
- Les dépassements de délai du compactage étaient signalés comme des dépassements de la capacité du contexte (#583).
- En attendant le résumé généré en arrière-plan, l’état affichait une phrase aléatoire au lieu de « Compactage de la conversation ».
- La jauge d’utilisation du contexte oscillait après le compactage.
- Si la demande de résumé en cache était indisponible, une erreur de compactage interrompait la réponse au lieu de relancer le compactage sans cache (#661, thanks @Lahai-Roi).
- Sous Windows, des commandes pouvaient encore s’exécuter et modifier des fichiers après expiration du délai de démarrage (#663, thanks @Lahai-Roi).
- Sous Windows, la fusion des modifications d’un agent isolé échouait si le projet suivait des liens symboliques vers des fichiers (#665, thanks @Lahai-Roi).
- Sur mobile, les requêtes en cours pouvaient échouer si vous changiez d’application au moment de la déconnexion (#667).
- Sur les tablettes et téléphones dépliés, Entrée envoyait le message au lieu d’insérer un saut de ligne et Retour fermait l’application plutôt que l’écran actuel (#668).

## v1.5.7 - 2026-12-17

Cette version ajoute le nettoyage manuel et automatique des points de contrôle, rend les longues conversations Antigravity ACP plus fiables et supprime l'espace superflu au-dessus de la zone de saisie sur mobile.

### Nouvelles fonctionnalités

- **Points de contrôle du projet** — Ajout de l'utilisation du stockage et de « Effacer tous les points de contrôle » sous Réglages du projet › Points de contrôle. L'effacement des points de contrôle laisse les fichiers, les conversations et l'historique Git intacts (#589).
- **Nettoyage automatique** — Ajout de l'option « Nettoyer les points de contrôle lors de la suppression automatique des sessions » sous Réglages › Général › Sessions. Elle est activée par défaut et conserve les points de contrôle utilisés par d'autres sessions.

### Modifications

- Modification des nouveaux profils pour archiver les sessions après 7 jours d'inactivité et les supprimer 30 jours après l'archivage. Les réglages existants restent inchangés.
- Modification de `session` `send` dans les discussions de bots pour accepter `notify: false`. Utilisez cette option pour ignorer l'avis de fin automatique lorsque l'autre session répond directement (#590).
- Modification de la façon dont les agents choisissent leurs modèles. Définir uniquement l'effort de raisonnement conserve le modèle du rôle et ses modèles de secours. Nommer un modèle utilise uniquement ce modèle.
- Modification de l'environnement d'exécution de la mémoire sous Windows pour inclure un fichier `vector.dll` signé (#602).

### Corrections de bugs

- Correction d'Antigravity ACP qui marquait un tour comme terminé lorsque le modèle affichait des appels d'outils et leurs résultats sans exécuter réellement les outils (#598).
- Correction d'Antigravity ACP qui relançait des requêtes trop volumineuses après un compactage ou utilisait une mauvaise limite de requête après un changement de modèle (#599).
- Correction d'Antigravity ACP qui signalait la réussite d'un changement d'effort de raisonnement alors que le niveau demandé n'avait pas pris effet.
- Correction du nettoyage des points de contrôle qui interférait avec le travail en cours ou supprimait des données encore nécessaires à Annuler après un redémarrage.
- Correction des agents qui ignoraient silencieusement un répertoire de travail en conflit dans un worktree géré. Mixdog signale désormais le conflit avant le démarrage de l'agent (#569).
- Correction d'un problème qui, à la reprise d'un agent sur un modèle de secours, le faisait brièvement revenir au modèle d'origine malgré son quota épuisé.
- Correction de la barre d'état placée trop haut au-dessus de la zone de saisie sur mobile et décalant la conversation lors de sa fermeture (#603, #610, thanks @Lahai-Roi).
- Correction des éléments de la barre latérale droite qui sautaient lorsque Contexte s'actualisait pendant une réponse.
- Correction des jetons OAuth Anthropic fraîchement actualisés qui étaient parfois perdus lorsque deux processus enregistraient des identifiants en même temps (#604).
- Correction de la surveillance du curseur sous Windows qui s'arrêtait lorsque l'assistant de saisie avec privilèges élevés se fermait.
- Correction d'une mise à jour du relais qui empêchait les utilisateurs de se connecter à distance à l'application web (#597).

## v1.5.6 - 2026-12-16

Cette version ajoute la prise en charge multi-compte pour Antigravity ACP, introduit le mode GPT-6.3 Persistent et facilite la navigation dans les longues conversations.

### Nouvelles fonctionnalités

- **Comptes Antigravity ACP** — Ajout de plusieurs comptes Google, du suivi d'utilisation par compte et de deux modes de bascule automatique : « Changer à la limite » et « Plus de marge d’abord » (#512).
- **Sélection du compte** — Ajout de la sélection du compte par modèle et de plafonds d'utilisation par compte. Lorsqu'un compte épinglé ou choisi manuellement atteint son plafond, le travail s'arrête là au lieu de changer de compte.
- **Mode GPT-6.3 Persistent** — Ajout du niveau de raisonnement ∞ et de `/persistent` pour l'API OpenAI et les modèles éligibles d'abonnement ChatGPT (#563).
- **Bascule automatique de secours** — Ajout du relais automatique vers un modèle de secours lorsqu'un agent ACP atteint son quota en cours de tâche. Les nouvelles sessions utilisent également ce modèle jusqu'à la réinitialisation du quota (#510).
- **Gestion des modèles** — Ajout des favoris et du contrôle de visibilité pour les modèles ACP, ainsi que de quatre niveaux de raisonnement pour DeepSeek (#545, #532, thanks @Lahai-Roi).
- **Sélection du modèle d'agent** — Ajout de la possibilité de nommer un modèle dans la discussion afin que l'agent continue de l'utiliser jusqu'à ce que vous en demandiez un autre.
- **Recherche dans les conversations et horodatages** — Ajout de `Ctrl+F` (`Cmd+F` sur macOS) pour rechercher dans les messages chargés, ainsi que des horodatages et des boutons « Copier » sur ordinateur et téléphone (#532, #546, #560, thanks @Lahai-Roi).
- **Menu d'envoi** — Ajout de « Insérer maintenant » et « Exécuter après cette tâche » par appui long ou clic droit sur Envoyer pendant une réponse.
- **Thèmes de couleurs** — Ajout de 15 thèmes pour les modes clair et sombre, ainsi que du paramètre `reply-bold` pour choisir la couleur du texte en gras dans les réponses (#561).
- **Liens de session** — Ajout de Copier › Lien de la session pour ouvrir des conversations depuis d'autres applications via `mixdog://session/<id>`, y compris dans l'AppImage Linux (#519).
- **Visuels des sous-agents** — Ajout de cartes dans la conversation principale pour rouvrir les visuels créés par des sous-agents.
- **Dictée** — Ajout d'un vocabulaire pour les noms et termes spécialisés, d'une forme d'onde sur le bouton Envoyer et d'un bouton séparé « Ignorer l'enregistrement » (#551).
- **Réglages par la discussion** — Ajout de commandes de discussion pour les notifications, le vocabulaire de dictée, la vue de démarrage, les onglets de session, les suggestions de message suivant, l'historique de défilement du terminal et le nettoyage automatique.
- **Gestion des tâches** — Ajout de planifications cron personnalisées, du nettoyage automatique des commandes et agents terminés, et d'une option pour n'exécuter les compétences que sur demande explicite (#530, #547, #335, #534).
- **Génération de médias** — Ajout des contrôles d'agrandissement pour Dreamina CLI 1.5.2 et de la génération d'images à fond transparent via l'API Nano Banana 3.

### Modifications

- Modification des agents pour utiliser Explore lors des recherches larges et ne lire que le contexte encore manquant. Les grandes recherches affichent désormais un extrait par fichier avec les numéros de ligne correspondants.
- Ajustement des instructions d'agents pour les rendre plus concises, activation de l'édition par lignes sur les modèles pris en charge et extension du cache de prompts Claude d'une heure aux sous-agents.
- Modification des agents pour exécuter Git et `gh` via le shell et gérer les worktrees avec `worktree`. Connectez-vous à GitHub sur votre PC avec `gh auth login`.
- Modification de la correspondance des outils dans les hooks : remplacez `git` et `github` par `shell` ou `worktree`. Désactiver Git dans les réglages ne bloque pas les commandes Git ou `gh` lancées dans le shell.
- Ajustement du démarrage et du changement de session pour ouvrir les conversations plus vite et réduire l'utilisation mémoire des longues discussions et vues inactives.
- Ajustement de la taille de police par défaut des réponses et de la zone de saisie à 15px. Les réponses en streaming et les cartes d'outils conservent votre position de lecture en s'allongeant et affichent le compteur d'outils en direct.
- Modification du panneau latéral pour séparer la liste des fichiers des diffs individuels et demander confirmation avant d'ouvrir des fichiers dans des applications externes.
- Modification de l'affichage de la vitesse de sortie et séparation de l'utilisation des résumés de celle du chat. `/doctor` vérifie désormais le modèle et le compte actuels et signale les vérifications qu'il n'a pas pu effectuer.
- Modification de la génération des titres de session et des vérifications planifiées de Maintainer pour passer sur votre modèle de secours configuré lorsque le modèle principal atteint son quota.
- Modification de la sélection média « Auto » pour réutiliser le dernier générateur utilisé pour chaque type de média, sauf si un modèle est épinglé. Si la suppression d'arrière-plan échoue, vous recevez tout de même l'image générée avec la raison.
- Ajustement des transferts sur téléphone pour envoyer les fichiers plus vite et reprendre les téléchargements ainsi que la lecture média interrompus après reconnexion.

### Corrections de bugs

- Correction d'Annuler qui supprimait des fichiers après un renommage ne changeant que la casse dans des dossiers insensibles à la casse. Annuler laisse désormais le fichier intact et explique pourquoi.
- Correction des reprises planifiées manuellement qui ne s'exécutaient pas lorsque la reprise automatique était désactivée. Correction également des commandes sur téléphone qui planifiaient, annulaient ou poursuivaient sur un autre modèle dans la mauvaise discussion.
- Correction de la mémoire et de la recherche qui restaient indisponibles après l'arrêt inattendu de leur base de données.
- Correction de l'analyse de code qui ne prenait pas en compte les modifications non enregistrées dans l'éditeur actif après reconnexion.
- Correction des blocages de l'application, des changements de session bloqués et des onglets affichant la conversation précédente lorsque plusieurs agents tournaient simultanément (#564).
- Correction des zones vides et de la perte de position lors d'un défilement rapide dans de longues discussions. Correction également de la zone de saisie qui se redimensionnait en boucle jusqu'au plantage de l'application (#536).
- Correction des messages en file d'attente qui disparaissaient derrière la zone de saisie et des compteurs d'outils existants qui s'effaçaient à l'arrivée de nouveaux appels.
- Correction des agents qui poursuivaient leur travail, annulaient des questions ou répondaient deux fois en attendant votre réponse ou votre approbation (#535).
- Correction des réponses paraissant terminées alors que des agents en arrière-plan tournaient encore. Correction également des bots qui refusaient vos instructions directes pendant un relais (#553).
- Correction des sous-agents qui envoyaient des rapports en double et ne recevaient pas les images jointes aux messages envoyés en cours de réponse.
- Correction des tentatives Claude qui figeaient les agents après un compactage. Correction également du compactage qui échouait au lieu de changer de modèle lorsque le modèle de résumé atteignait son quota (#550).
- Correction des limites de contexte personnalisées perdues après un changement de modèle. Correction également du quota d'un modèle qui bloquait d'autres modèles indépendants sur le même compte (#562, #548).
- Correction d'Antigravity qui perdait les niveaux de raisonnement enregistrés, affichait des modèles obsolètes après un changement de compte et échouait à s'installer sous Windows (#566).
- Correction d'Antigravity qui effaçait l'utilisation du contexte affichée pendant les appels d'outils et omettait les messages récents lors du résumé de longues conversations.
- Correction de `gpt-6.3-astra` qui n'acceptait pas les images avec un abonnement ChatGPT (#559).
- Correction des scripts Windows échouant dans les chemins contenant des espaces, de la configuration des worktrees incapable de lancer `npm` et des terminaux s'ouvrant à la mauvaise taille (#565).
- Correction des tâches Dreamina qui attendaient indéfiniment derrière des requêtes précédentes. Après un redémarrage, Mixdog vérifie désormais les résultats des tâches déjà payées.
- Correction des actions du navigateur qui échouaient après un changement de page ou s'appuyaient sur une vue périmée d'une fenêtre Chrome masquée. Correction également des onglets Visualize qui basculaient sans raison ou restaient vides après reconnexion (#531, #533, #554).
- Correction des connexions téléphone lentes et du partage d'écran PC qui se coupait avant l'apparition de la vidéo. Correction également des contrôles qui se chevauchaient, des listes Studio tronquées et des miniatures GIF et WebP manquantes (#557, #556, #552).

## v1.5.5 - 2026-12-09

Cette version ajoute la révision de Goal dans la discussion, stabilise le défilement de la transcription, et corrige les cartes de question en attente ainsi que la suppression des worktrees partagés.

### Nouvelles fonctionnalités

- **Révision de Goal dans la discussion** — Ajout de `revise` à l'outil `goal` afin qu'un agent puisse modifier le Goal actif à votre demande (#495, thanks @moooohung).

### Modifications

- Modification de l'affichage de la transcription afin que votre position de lecture reste plus stable lors du défilement, du redimensionnement de la fenêtre ou du déploiement de lignes d'outils.
- Modification des agents ACP pour qu'ils continuent de répondre automatiquement après avoir atteint la limite de sortie et réessaient une fois après un refus.
- Modification du compactage pour ne tronquer en premier les anciens résultats de `read` et `grep` que pour les conversations qui ne tiennent dans le contexte d'aucun modèle.
- Modification de Réglages › Gestion des modèles pour afficher un état de chargement ou d'échec au lieu de zéro pendant le chargement des listes de modèles.
- Ajustement de la recherche, de l'explorateur, du streaming et de la surveillance de l'espace de travail afin de consommer moins de CPU et de mémoire.
- Modification des écrans tactiles pour afficher Copier et Annuler sous votre message sous forme d'icônes distinctes au lieu d'un menu ⋯.
- Ajustement de l'espace sous votre message afin que ses icônes Copier et Annuler ne touchent plus la réponse en dessous.
- Modification de l'agent afin qu'il réponde à un message envoyé en cours de tâche avant de retourner attendre les tâches en arrière-plan.
- Modification du compactage pour conserver un index des fichiers et recherches récemment explorés par l'agent, afin qu'il garde ses repères après le compactage.
- Modification du compactage automatique pour s'arrêter pour le reste du tour avec un avis et demander à l'agent de conclure et de répondre avec ce dont il dispose lorsqu'il se répète trois fois sans modification ni réponse entre-temps.
- Modification des réponses dans les langues autres que l'anglais afin de conserver les emprunts couramment utilisés par leurs locuteurs au lieu de les remplacer par des mots natifs.

### Corrections de bugs

- Correction d'une carte de question encore en attente de réponse qui se repliait comme fermée à la fin de son tour (#523).
- Correction d'un worktree partagé par plusieurs sessions lors d'une exécution précédente qui ne pouvait plus être supprimé après que toutes les sessions l'avaient quitté (#526).
- Correction d'une session ACP remplacée par une nouvelle, avec résumé de la conversation, sans aucun avis (#527).
- Correction des fournisseurs partageant une même limite qui ne cumulaient pas leur utilisation, et de la limite 7D d'Antigravity qui incluait les modèles Argon.
- Correction d'une session de code contenant des exécutions d'outils repliées qui sautait à la fin à l'ouverture, et des panneaux de sous-agents qui clignotaient avant d'être prêts.
- Correction de la relance d'une exécution échouée de tâche planifiée ou de webhook qui la transformait en message saisi ordinaire.
- Correction des serveurs MCP stdio qui échouaient au démarrage ou se terminaient en n'affichant que `transport closed` sans raison.
- Correction des modifications dans les sous-modules Git et `.git/info/attributes` qui n'atteignaient pas l'espace de travail.
- Correction des suggestions de message suivant qui proposaient du formatage Markdown ou des avis de l'assistant.
- Correction du bouton d'envoi sur téléphone qui n'atteignait pas l'extrémité droite de la zone de saisie pendant l'exécution d'un tour.
- Correction de la coche de lecture sous un message envoyé qui se trouvait loin du bouton de copie sur téléphone.
- Correction de la limite d'allers-retours d'un bot avec un autre agent qui ne repartait pas à zéro lorsque vous envoyiez vous-même un message au bot (#529).
- Correction de la répartition du panneau Contexte qui clignotait à chaque mise à jour de la mesure du contexte.
- Correction du mode onglet unique qui restait sur Studio lorsque vous reveniez via le bouton Sessions, et de Retour qui sautait la session que vous veniez de consulter.
- Correction d'une recherche arrêtée par sa limite de temps qui n'indiquait parfois pas le fichier où elle s'était arrêtée.
- Correction de la fermeture qui laissait parfois tourner un processus de vérification CLI d'agent.
- Correction des sessions qui sautaient ou rebondissaient en changeant de catégorie dans la barre latérale Sessions, les lignes glissant désormais en douceur sans décaler la liste pendant le défilement.
- Correction de la transcription qui sautait ou se décalait pendant la fin du chargement d'une session.
- Correction des listes de modèles Dreamina qui se bloquaient ou effaçaient les modèles déjà chargés pendant le chargement, et des vérifications de prix en crédits dans Studio qui chargeaient parfois indéfiniment au lieu d'expirer.
- Correction des sessions ACP qui comptaient mal l'utilisation du contexte au fil des étapes d'outils et compactaient avant la limite configurée.
- Correction de la modification d'une tâche planifiée dotée d'une expression cron personnalisée qui la remplaçait par un déclenchement quotidien à 09:00 lors de l'enregistrement (#530).
- Correction d'une session ACP remplacée avec résumé de la conversation après un changement de réglage ou de compétence suivant un compactage manuel (#527).
- Correction de Reconnecter pour Dreamina qui ne relançait pas la connexion lorsque la connexion enregistrée avait expiré.
- Correction de la zone de saisie, du dock latéral et du panneau des sessions qui se décalaient lorsqu'un volet basculait vers une autre session.
- Correction des mises à jour automatiques de l'environnement d'exécution des modèles locaux qui restaient bloquées à 99 % au lieu de basculer vers le nouvel environnement lorsqu'elles se terminaient pendant la fin d'une requête de modèle local, bloquant les mises à jour manuelles, les installations et les retours en arrière.
- Correction des serveurs MCP, terminaux et autres programmes sous macOS qui se bloquaient parfois au démarrage lorsque plusieurs démarraient au même moment.
- Correction de la mémoire qui ne parvenait pas à démarrer sous Windows lorsque le système avait réservé les ports qu'elle essaie en premier.

## v1.5.4 - 2026-12-07

Cette version ajoute Annuler pour ramener une conversation et ses modifications de fichiers à un message donné, ajoute le fournisseur StepFun, et corrige un plantage du démon sur du texte coréen ainsi que les sauts de la transcription.

### Nouvelles fonctionnalités

- **Annuler** — Ajout d'Annuler dans le menu d'un message envoyé pour ramener la conversation à ce point et restaurer les fichiers modifiés par la suite (#485).
- **Restauration forcée des fichiers modifiés à la main** — Ajout d'une option pour restaurer les fichiers modifiés à la main lors d'Annuler, avec Réappliquer pour rétablir ces modifications.
- **Fournisseur StepFun** — Ajout de StepFun comme fournisseur par clé API, avec affichage de l'utilisation Step Plan pour les régions mondiale et Chine (#497, merci à @moooohung).

### Modifications

- Modification du bouton Compacter pour toujours résumer quelle que soit la taille de la conversation, chaque compactage n'envoyant qu'une seule requête au modèle.
- Modification des avis, notifications toast et messages d'erreur pour qu'ils s'affichent dans votre langue plutôt qu'en anglais brut, le texte d'origine restant accessible dans les détails.
- Modification des approbations du navigateur pour qu'elles n'apparaissent que lorsqu'un bouton confirme un paiement ou une commande, avec la même règle sur téléphone et PC.
- Modification des appels d'outils ayant perdu leur résultat lors d'un plantage pour qu'ils s'affichent comme Interrompu au lieu de tourner indéfiniment (#484, merci à @22nsuk).
- Modification du panneau des sessions pour qu'il cède la place dans les fenêtres étroites au lieu de recouvrir la conversation.
- Modification des documents Office générés à partir de HTML pour garder leurs images d'aperçu de page hors du dossier du document (#338).
- Suppression du bouton de rangement du rail des sessions, puisque la liste se range désormais toute seule.
- Ajustement des boutons d'un message envoyé pour qu'ils tiennent sur une seule ligne, et amélioration du temps de démarrage de l'application.

### Corrections de bugs

- Correction du démon qui plantait et faisait perdre le travail de toutes les sessions ouvertes lorsque l'agent d'exploration traitait du texte coréen (#516, #517).
- Correction de la transcription qui sautait pendant la génération d'une réponse, à la fin d'un tour ou lors du déploiement d'une ligne d'outil à la fin de la conversation.
- Correction d'un dossier de projet qui restait verrouillé après l'archivage de ses sessions et la suppression du projet, nécessitant un redémarrage pour le renommer (#518).
- Correction des palettes `@` et `/` qui ne s'ouvraient pas après le premier message d'une nouvelle conversation tant que l'on ne cliquait pas de nouveau dans la zone de saisie.
- Correction de Copier la réponse qui ne copiait que le dernier bloc d'une réponse comportant plusieurs blocs (#501).
- Correction de certaines conversations dans les salons de bots qui s'affichaient sous forme d'écran vide.
- Correction des réponses des bots Antigravity qui apparaissaient comme des messages vides dans les salons de groupe (#503).
- Correction de Mixy qui disparaissait parfois de la barre latérale après le compactage de sa conversation (#511).
- Correction des agents Antigravity qui démarraient lentement sur un disque dur et échouaient avec `it did not answer initialize within 60 s` après un compactage (#500).
- Correction du fournisseur Gemini intégré qui limitait les modèles Gemini 4 à un contexte de 256 000 tokens au lieu de la fenêtre indiquée par l'API (#505).
- Correction de la hauteur du panneau latéral qui ne pouvait pas être ajustée lorsqu'il était ancré en bas (#514).
- Correction de la liste des agents qui affichait Ultrafast après avoir sélectionné Fast à la suite d'un changement de compte OpenAI (#515).
- Correction de `setup` qui renvoyait `effortAuto: true` pour des modèles dépourvus de raisonnement Auto, tels que Grok 4.7 et Gemini 4 Carbon (#504).
- Correction de `setup` qui échouait lors de la création, de l'enregistrement ou de la suppression d'un workflow avec `operation id is required` (#520).
- Correction de la création d'une session en mode `worktree` via l'outil `session` qui échouait avec `InvalidParams` (#509).
- Correction de `visualize open` depuis un sous-agent qui signalait un succès sans qu'aucun onglet n'apparaisse dans le panneau latéral (#498).
- Correction de l'aperçu sous Réglages › Affichage › Zone de saisie qui ne correspondait pas à la disposition actuelle (#507).
- Correction de l'enregistrement d'un modèle pour Explore lorsqu'il était désactivé qui ne conservait rien, et d'un test échoué de fournisseur personnalisé qui affichait son erreur en double.
- Correction de l'ajout d'une adresse de connecteur injoignable qui fermait la boîte de dialogue sans rien indiquer ; la raison s'affiche désormais avant tout ajout.
- Correction de la liste des appareils connectés qui restait à 0 après l'approbation d'un appareil jusqu'à une reconnexion (#490).
- Correction des tableaux d'utilisation des abonnements qui se cassaient ou défilaient latéralement sur téléphone et dans les fenêtres étroites (#492).
- Correction des aperçus impossibles à rouvrir depuis une conversation dans l’application mobile, et des changements ou fermetures d’onglet effectués sur le téléphone qui n’atteignaient pas le PC.
- Correction du total de la vue détaillée Contexte qui ne correspondait pas à l'utilisation mesurée (#488).
- Correction de la valeur de contexte qui augmentait juste après un compactage alors que la conversation avait raccourci.
- Correction d'une image collée qui était enregistrée sous un nom de fichier différent de sa légende (#487).
- Correction d'une clé API ou d'un secret court qui masquait des mots courants dans les messages d'erreur des fournisseurs (#479).
- Correction du paramètre de nombre maximal de tokens de sortie d'un fournisseur personnalisé qui n'atteignait pas la requête, et des agents qui ne trouvaient pas un fournisseur sous le nom que vous lui aviez donné.
- Correction de l'application qui ne parvenait pas à démarrer un moteur lorsqu'un ancien enregistrement d'exécution subsistait (#478).

### Divers

- Mise à jour du runtime llama.cpp intégré pour prendre en charge Qwen4-35B-A3B (#491).
- Mise à jour des dépendances faisant l'objet d'avis de sécurité, notamment `dompurify`, `ws`, `electron` et `vite` (#470, #471, #472, #473, #474).

## v1.5.3 - 2026-12-03

Cette version ajoute le connecteur Dreamina, enrichit Studio avec l'édition d'images et de vidéos, ajoute la citation de réponses avec une discussion parallèle et les suggestions de message suivant, et rafraîchit l'interface mobile aux côtés de l'isolation d'Antigravity, du compactage et de la fiabilité des médias.

### Nouvelles fonctionnalités

- **Studio et outil média enrichis** — Ajout de l'édition d'images et de vidéos, de vues Studio scindées et de tableaux galerie, de la progression en direct conservée après redémarrage et d'actions correspondantes dans l'outil `media`.
- **Connecteur Dreamina** — Ajout de Dreamina dans Extensions › Connecteurs pour générer et modifier des images, des vidéos et de l'audio dans Studio et avec l'outil `media`.
- **Citation et discussion parallèle** — Ajout d'un menu de sélection sur les réponses pour citer des passages sous forme de blocs supprimables ou poser des questions complémentaires dans une discussion parallèle `/btw` (#346).
- **Suggestions de message suivant** — Ajout d'une suggestion facultative dans la zone de message après les réponses sous Réglages › Affichage › Conversation, à accepter avec Tab ou la flèche droite (#443).
- **Webhooks Telegram** — Ajout d'un type de webhook `telegram` qui vérifie lui-même son en-tête `X-Telegram-Bot-Api-Secret-Token` sans exposer le secret aux exécutions (#464).
- **Collage d'images depuis le presse-papiers sur Android** — Ajout du collage d'images depuis le presse-papiers via le clavier Android et le menu d'ajout de la zone de message.

### Modifications

- Modification des menus mobiles, des Réglages, des écrans de commandes et de Studio pour utiliser des feuilles inférieures, une navigation dans les Réglages à deux niveaux, des palettes en plein écran et des mises en page respectant les zones sûres.
- Modification des conversations reprises pour qu'elles démarrent leur premier tour sans attendre la connexion des serveurs MCP ; les appels vers des serveurs en cours de connexion attendent et réessaient proprement.
- Modification des sessions Antigravity pour les exécuter dans des processus serveur isolés et préchauffer un unique serveur de réserve pour les nouvelles tâches, réduisant les temps d'attente au démarrage et les processus résiduels.
- Modification de la dictée vocale pour utiliser le dossier, les fichiers et les termes récents de la session comme contexte, tout en filtrant les bruits hors parole et les boucles répétitives.
- Modification des fichiers locaux trop volumineux pour qu'ils soient joints par leur chemin afin que l'IA puisse les lire directement sur le disque au lieu d'échouer avec une erreur de taille (#463).
- Modification du décompte de tokens GPT dans la vue Contexte pour utiliser le vocabulaire publié du tokenizer et l'afficher sous forme d'un seul total combiné.
- Ajout des champs actifs `provider` et `model` de la session aux charges utiles du hook `PreToolUse` (#332).
- Ajustement des mises en page bureau, des Réglages, des boîtes de dialogue, de l'éditeur d'itinéraires, des menus de modèles de Studio et des traductions en 11 langues pour des écrans étroits plus nets et des avis plus clairs.

### Corrections de bugs

- Correction des importations de mots de passe et de cookies depuis Chrome 157+ sous Windows qui échouaient avec une seule erreur générique d'élévation, en mettant à jour le programme auxiliaire et en séparant les messages d'échec d'élévation (#468).
- Correction des approbations du navigateur qui apparaissaient aussi en double sous forme de carte d'outil `approval requested by hook`, et des approbations ACP externes qui perdaient leur nom d'agent ou leurs règles de consentement uniquement persistantes.
- Correction des vérifications de quota Antigravity qui lançaient des processus CLI en arrière-plan à l'état inactif ; l'utilisation n'interroge désormais le serveur officiel en cours d'exécution que lorsqu'une session est active (#461).
- Correction du compactage ACP qui abandonnait des sessions ou perdait des résultats d'outils en cas d'échec ; les résumés sont désormais enregistrés de manière atomique et conservent des résultats d'outils plus complets.
- Correction de la génération d'images Gemini et des téléchargements de médias qui échouaient avec des erreurs HTTP/2 et des messages `fetch failed` peu clairs.
- Correction des compétences sans déclencheur `when_to_use` qui omettaient leur description et suppression de la limite d'affichage à 80 compétences (#459).
- Correction de la liste des modèles ChatGPT qui prenait du retard sur les modèles nouvellement publiés.
- Correction de la transcription qui sautait lors du glissement de la barre de défilement ou de la sélection de texte, et s'affichait brièvement au-dessus d'un espace vide lors du retour à une session.
- Correction du défilement des transcriptions contenant des tableaux qui faisait croître continuellement la mémoire de la page sur le bureau.
- Correction des fenêtres qui ne répondent plus ou des moteurs de rendu arrêtés par le système qui restaient vides, en proposant de recharger et en ajoutant une action de rechargement de l'interface dans la zone de notification.
- Correction des pages de visualisation qui restaient masquées en attendant votre saisie et des images insérées par script qui ne se chargeaient pas dans l'application sur téléphone.
- Correction des Réglages sur téléphone qui piégeaient le focus clavier au lieu de revenir proprement en arrière en appuyant sur Échap.
- Correction du démarrage de la mémoire sous Windows qui se figeait pendant plusieurs minutes lorsque le système d'exploitation réserve des ports dans la plage d'analyse.
- Correction des balises `<br>` issues d'une réponse de modèle qui se retrouvaient littéralement dans les titres de session générés.
- Correction des sessions placées sous Action requise ou En cours qui ne pouvaient pas être glissées vers Favoris ou des dossiers de projet dans la barre latérale.
- Correction du sélecteur de modèles qui s'ouvrait avec le modèle sélectionné hors de la vue et du clic central qui faisait défiler la liste.
- Correction des aperçus de fichiers modifiés par un agent en dehors du dossier du projet qui ne s'ouvraient pas, et déplacement des avis de fichier manquant et d'échec d'aperçu à côté du panneau.
- Correction de l'indicateur de saisie dans les discussions de bot qui ne suivait pas la dernière réponse du tour.
- Correction des agents en cours de finalisation qui affichaient brièvement un état `unknown` avant de se stabiliser.
- Correction des boutons d'icône mobiles conservant une surbrillance de survol bloquée, du bouton `+` du tiroir tronqué sur les téléphones étroits et des lignes des Réglages qui ne passaient pas à la ligne.
- Correction de la palette de commandes tronquée sous les fenêtres de bureau étroites et suppression du bouton d'actualisation en double au-dessus des comptes Antigravity ACP connectés.
- Correction des dépassements du budget de pièces jointes qui supprimaient trop de pièces jointes antérieures au lieu de les réduire proprement par référence.
- Correction d'une liste Mes compétences vide qui répétait le bouton d'ajout au lieu d'afficher un message d'état vide.
- Correction des questions et transferts Antigravity qui duraient longtemps et semblaient avoir déjà reçu une réponse ; la carte reste désormais ouverte jusqu'à ce que vous répondiez.
- Correction des sessions de codage classiques qui demandaient une approbation pour chaque appel d'outil Antigravity non classifié.

## v1.5.2 - 2026-12-01

Cette version partage l'ordre de la barre latérale Sessions entre le bureau et le téléphone, et corrige la vue d'écran sur le téléphone, la connexion à un connecteur ainsi qu'une liste d'agents vide.

### Modifications

- Modification de l'ordre des sections et des dossiers de projet dans la barre latérale Sessions afin qu'il soit partagé entre le bureau et le téléphone ; les sections peuvent désormais être déplacées au-dessus ou en dessous des projets (#426).

### Corrections de bugs

- Correction de la vue d'écran d'un onglet du navigateur sur le téléphone qui déconnectait le bureau, empêchant la vue d'apparaître (#445).
- Correction de la connexion à des connecteurs tels que Capacities qui était refusée avec `invalid_scope` (#444).
- Correction de la liste Agents dans Workflows qui restait vide lorsque les instructions des agents étaient longues (#446).
- Correction de la suppression d'une puce de pièce jointe qui réduisait les espaces consécutifs dans le message en cours de saisie (#447, merci à @22nsuk).
- Correction d'une réponse OpenAI interrompue lorsqu'elle commençait juste avant la limite de 60 minutes de la connexion (#449).
- Correction de `/resume` dans le terminal qui n'ouvrait pas la conversation choisie, et de la fermeture du terminal qui prenait plus de 2,5 secondes (#452).
- Correction des options de la barre Utilisation, telles que le pourcentage et le nombre d'emplacements, qui revenaient à leurs valeurs par défaut après le redémarrage de l'application de bureau (#451).
- Correction de toutes les recherches web qui échouaient lorsqu'elles étaient redirigées vers Antigravity (#453).
- Correction d'Antigravity qui affichait « Aucun modèle » pour un compte Google ne disposant que de modèles Gemini (#454).
- Correction des modèles de l'API OpenAI tels que GPT-6.2 Sol et GPT-6.2 Astra qui manquaient dans la liste des modèles (#457).
- Correction d'un message envoyé depuis le téléphone qui n'était pas remis avant votre retour dans l'application si vous la quittiez juste après l'envoi (#427).
- Correction de la branche affichée pour un projet sur un Mac qui restait sur l'ancienne après deux changements de branche très rapprochés.
- Correction du bouton du microphone qui disparaissait de la zone de message, sur le bureau et le téléphone, après une mise à jour pour ceux qui avaient installé la transcription vocale auparavant.
- Correction des modifications d'un tour qui affichaient une erreur au lieu du diff pour un fichier modifié en dehors du dossier du projet.
- Correction d'un Mac qui se figeait pendant des dizaines de secondes lorsque plusieurs documents Office étaient convertis ou prévisualisés en même temps.
- Correction de l'état de l'outil en cours d'exécution qui perdait ce qu'un outil avait signalé au démarrage de l'appel d'outil suivant.
- Correction de l'application iOS qui n'avait pas été mise à jour avec 1.5.1 ; le build TestFlight correspond désormais à l'application Android.

## v1.5.1 - 2026-11-30

### Modifications

- Les erreurs affichent désormais un titre court et la prochaine étape, avec le texte d'origine sous « Afficher les détails » ; les états transitoires ne sont plus affichés comme des erreurs.
- Amélioration globale de l'efficacité et du taux d'erreur des outils intégrés.
- Recherche de fichiers et consultation de la structure du code plus rapides dans les dossiers volumineux.
- Ajout de l'option « Afficher le pourcentage dans la barre » dans le menu Utilisation ; lorsqu'elle est activée, le pourcentage d'utilisation de la période la plus longue s'affiche en chiffres sous la jauge de chaque fournisseur dans la barre (#441).
- Ajustement des titres dans les réponses pour les rendre plus petits et plus légers, afin que les titres de section ne dominent plus le texte environnant.

### Corrections de bugs

- Correction de l'échec des résumés de conversation et du nettoyage de la mémoire lorsque les fournisseurs sont connectés uniquement par connexion au compte ; les sessions Antigravity s'arrêtaient au premier résumé (#429, #431).
- Correction de Shift+Enter pendant la saisie en coréen qui déplaçait le dernier caractère à la ligne suivante et ajoutait une ligne vide supplémentaire (#425).
- Correction des commandes shell qui bloquaient une session pendant des dizaines de minutes sous Windows lorsque PowerShell ne démarrait pas ; le délai limite de l'appel couvre désormais aussi le démarrage, et un PowerShell 7 installé est privilégié par rapport à la version du Store (#428).
- Correction de l'interrupteur Git et GitHub qui signalait Git comme absent sous Windows alors que le panneau Git l'avait trouvé ; l'interrupteur, la liste des outils et le panneau recherchent désormais Git de la même manière (#424).
- Correction des instructions de suivi envoyées à un agent ayant consulté des images, qui étaient refusées avec « 0 of N images in this conversation are checked » ; les images déjà vérifiées ne sont plus recomptées et l'instruction d'un agent attend la fin de la vérification (#432, #434).
- Correction de la liste des modèles du profil du bot qui n'affichait pas les modèles Antigravity après la connexion d'Antigravity ; la liste suit désormais l'agent lorsqu'il devient prêt ou se déconnecte (#433).
- Correction du moteur qui ne démarrait pas après la mise à jour lorsque le dossier de données contient une jonction ou un lien symbolique ; les entrées liées sont désormais laissées en place (#416).
- Correction des messages envoyés pendant l'exécution d'une tâche qui apparaissaient au mauvais endroit ou pas du tout (#417).
- Correction des demandes de configuration issues d'une conversation qui n'atteignaient pas l'application de bureau ou attendaient longtemps sans réponse (#418).
- Correction des agents ACP qui étaient installés et mis à jour au démarrage alors que la fonctionnalité était désactivée (#419).
- Correction d'Antigravity qui s'affichait comme connecté avant la fin de la connexion à Gemini ; une étape échouée affiche désormais sa raison et une option pour réessayer (#423).
- Correction de Linux qui ouvrait une nouvelle connexion au trousseau à chaque lecture de clé, provoquant des demandes de déverrouillage répétées (#412 ; merci à @115dkk pour #421).
- Correction de certains programmes shell qui ne parvenaient pas à démarrer sous Windows (#415).
- Correction de l'incorporation mémoire (embedding) qui ne s'exécutait pas sous Linux (#414).
- Correction de la liste des modèles Vertex AI qui échouait toujours à se charger, et des modèles Gemini qui refusaient le niveau d'effort `xhigh` (#413 ; merci à @moooohung pour #422).
- Correction des sessions de bot qui recevaient des instructions de progression destinées aux sessions de codage (#410).
- Correction des tableaux larges, des titres longs et des liens de fichiers longs qui étaient coupés au bord de la conversation ; un tableau large défile désormais horizontalement.
- Correction de l'application sur téléphone qui renvoyait un message envoyé comme expiré après être revenue de l'arrière-plan.
- Correction des sessions archivées ayant dépassé leur durée de conservation qui n'étaient pas supprimées tant qu'une tâche shell était en cours d'exécution.
- Correction des serveurs MCP qui laissaient leurs processus actifs après leur arrêt.
- Correction de `mixdog exec` qui se terminait avec un code de sortie et un enregistrement différents de 1.4.5 en cas d'interruption.
- Correction de l'application iOS qui n'avait pas été mise à jour avec 1.5.0 ; le build TestFlight correspond désormais à l'application Android.
- Correction de la liste des modèles OpenCode Go qui restait vide sans raison ; les modèles activés dans la console OpenCode sont désormais affichés et, lorsqu'aucun n'est disponible, l'application indique quoi faire (#436).
- Correction de la mémoire qui ne démarrait pas sur les comptes Windows dont le nom d'utilisateur contient des caractères non anglais (#437).
- Correction des autres agents du même serveur qui étaient déconnectés avec « The agent's session was closed. » lorsqu'un agent mettait du temps à s'ouvrir.
- Correction des agents Antigravity dont la consommation de mémoire augmentait continuellement au fil d'une longue session.
- Correction des agents Antigravity qui compactaient la conversation sans cesse sur les tâches longues sans jamais terminer.
- Correction des agents signalés comme terminés alors que leur travail était encore en cours ; le rapport indique désormais ce qui est toujours en cours d'exécution.
- Correction des nombres et mots courts qui étaient masqués dans les conversations après la saisie d'un code de connexion d'appareil.
- Correction de l'outil mémoire qui pouvait supprimer toutes les mémoires enregistrées en cas de requête mal formée.
- Correction de l'utilisation mémoire de l'application qui augmentait fortement à mesure que l'historique affiché à l'écran s'allongeait.
- Correction d'un agent arrêté avec « Compact failed. » qui échouait de nouveau à chaque démarrage sous le même tag ; il démarre désormais dans une nouvelle session et l'échec indique sa cause (#435).
- Correction des planifications qui ne s'exécutaient pas à l'heure prévue et étaient ignorées silencieusement après un ajustement automatique de l'horloge du PC ; les exécutions ignorées sont désormais consignées.
- Correction de la conversation qui cessait de suivre une réponse en cours au moindre effleurement de la molette de la souris ou du pavé tactile ; le suivi ne s'arrête désormais que lorsque vous faites défiler vers le haut.
- Correction d'une page de connexion Google qui s'ouvrait toute seule dans le navigateur lors des actualisations de l'utilisation d'Antigravity, par exemple après la sortie de veille du PC (#442).
- Correction de la connexion à Antigravity qui restait bloquée sur « En attente… » sans lien ni page de navigateur sur certains PC Windows ; elle indique désormais l'étape en cours et la raison de l'échec (#440).
- Correction de Computer Use qui cliquait au mauvais endroit avec les modèles Gemini.
- Correction des sessions Antigravity qui résumaient de nouveau la conversation au tour suivant un compactage, et de la vitesse des jetons qui affichait des valeurs impossibles.
- Correction des lignes de la conversation qui scintillaient ou se décalaient pendant qu'un agent travaille : cartes d'outils qui clignotaient, cartes de questions qui sautaient après une réponse (même depuis un autre appareil) et lignes d'attente en double.
- Correction d'un tour en attente d'une commande shell ou d'une tâche qui ne remarquait pas qu'un autre agent avait terminé ; l'attente se termine désormais dès l'arrivée du résultat, comme dans 1.4.5.


## v1.5.0 - 2026-11-28

Bonjour à toutes celles et ceux qui aiment Mixdog. Je suis Plankton, le mainteneur de Mixdog.

Tout d'abord, je suis vraiment désolé que cette mise à jour soit arrivée bien plus tard que prévu. Merci sincèrement d'avoir attendu si longtemps.

Dans Mixdog 1.5.0, j'ai reconstruit le moteur en Rust. C'était une transition majeure, menée en pensant à l'avenir à long terme de Mixdog. En conséquence, le moteur consomme beaucoup moins de mémoire, gère mieux plusieurs sessions et agents à la fois et fonctionne de manière plus rapide et plus stable.

Face à l'augmentation récente des suspensions de comptes Antigravity, j'ai introduit Antigravity ACP, qui se connecte au serveur ACP officiel de Google. Cette méthode passe par le serveur officiel et est connue pour présenter un risque de suspension moindre que la précédente. À l'avenir, veuillez utiliser Antigravity en installant et en connectant Antigravity ACP dans Réglages › Fournisseurs › Antigravity ACP.

Quelques erreurs peuvent encore subsister juste après la transition, mais je vais désormais de nouveau y répondre et les corriger tout de suite, comme auparavant. Je vais travailler dur pour vous montrer Mixdog progresser rapidement.

Lors du premier lancement après la mise à jour, vos données existantes seront converties au nouveau format et la progression s'affichera. Si vous avez beaucoup de données, cela peut prendre un moment, alors veuillez ne pas fermer l'application avant la fin.

Si vous rencontrez un problème, faites-le-moi savoir sur [GitHub Issues](https://github.com/tribgames/mixdog/issues) ou dans l'application via Réglages › À propos › Envoyer un commentaire. Notez qu'une fois que 1.5.0 a été exécuté sur un dossier de données, 1.4.5 ne peut plus l'ouvrir. Si vous envisagez de revenir à 1.4.5, copiez votre dossier de données (`~/.mixdog/data`, ou `C:\Users\<username>\.mixdog\data` sous Windows) avant de mettre à jour. Pour revenir en arrière, réinstallez 1.4.5 et remplacez le dossier de données par cette copie.

Encore une fois, merci sincèrement à toutes celles et ceux qui tiennent à Mixdog et qui l'ont attendu.

### Nouvelles fonctionnalités

- **Antigravity ACP** — Ajout d'une carte Antigravity ACP dans Réglages › Fournisseurs pour installer, se connecter et se déconnecter, avec ses modèles et niveaux d'effort dans le sélecteur de modèles.
- **Panneau de session** — Ajout de sections pour l'objectif, la liste de tâches, les agents, le contexte, les modifications et les sorties, avec une carte Agents qui regroupe les agents par rôle et par modèle et les filtre par état.
- **Onglets de fichiers du panneau latéral** — Ajout d'onglets de fichiers au panneau latéral conservant les modifications non enregistrées lorsque vous passez d'un onglet à l'autre.
- **Proxy réseau** — Ajout des modes proxy système, `http`/`https`/`socks5` personnalisé et désactivé avec un test de connexion dans Réglages › Système › Proxy réseau (#317).
- **Nouvelles sessions depuis n'importe quelle session** — Ajout de la possibilité de démarrer une nouvelle session indépendante depuis n'importe quelle session, et pas seulement depuis une discussion avec un bot (#336).
- **Liste des modèles Vertex AI** — Ajout à la liste des modèles proposés par les éditeurs Vertex AI afin que les nouveaux modèles Gemini et Claude apparaissent sans mise à jour de l'application (#363).

### Modifications

- Modification du changement de session pour afficher la conversation immédiatement et ne charger que la partie visible des longues conversations.
- Modification de la connexion à distance du téléphone pour lancer la connexion directe au PC dès son ouverture, et ajout de chemins de relais TCP et TLS pour les réseaux bloquant UDP.
- Modification des chaînes de secours pour accepter deux modèles d'un même fournisseur et afficher sur chaque ligne le mode de connexion de son itinéraire (#367, #340).
- Modification de Récents dans la barre latérale pour accepter le glisser-déposer : un favori qui y est déposé est retiré des favoris, et une session de projet quitte son projet (#395).
- Modification des actions du navigateur pour essayer d'abord les sessions existantes et identifiants enregistrés, ne déléguant que mots de passe, cartes, codes ou contrôles d'identité.
- Modification de l'application Android pour afficher un écran de reconnexion, se reconnecter automatiquement au retour du réseau ou à la réouverture de l'application, et proposer « Choisir un autre PC ».
- Modification de la suppression d'un worktree pour ne supprimer une branche que lorsque Mixdog l'a créée et que git la considère fusionnée.

### Corrections de bugs

- Correction du ralentissement ou du blocage de l'application avec de nombreuses sessions ouvertes (#316).
- Correction de l'échec de connexion directe du téléphone au PC depuis des réseaux externes, qui passait systématiquement par le serveur relais.
- Correction des clics Computer Use manquant leur cible sur les écrans HiDPI, et de la mise en pause par vos propres entrées de tous les agents au lieu du seul agent interrompu (#323).
- Correction des workers et sous-agents actifs affichés comme bloqués (#319).
- Correction des dates d'expiration des tickets de réinitialisation coupées dans la fenêtre d'utilisation (#324).
- Correction du chevauchement du texte de la ligne d'état en direct dans les fenêtres étroites (#326).
- Correction du clignotement du cadre de fenêtre lors d'un changement de focus sous Windows.
- Correction de l'arrêt du service d'arrière-plan lorsque le disque est plein.
- Correction de `/stop` qui signalait comme « Impossible d'arrêter » des tâches shell déjà terminées.
- Correction de l'ouverture tardive des panneaux latéraux dans l'application sur téléphone, de la déconnexion après un seul accusé de réception manqué et du blocage au démarrage de la saisie vocale.
- Correction de l'onglet d'une session archivée qui ne se fermait pas (#352).
- Correction des boutons de la boîte de dialogue des skins poussés hors de la zone visible (#384).
- Correction du bouton d'archivage placé à un endroit différent sur chaque ligne de session (#357).
- Correction de l'échec de connexion des périphériques HID choisis dans le navigateur intégré et de l'absence d'affichage de leurs noms (#313, #314).
- Correction de la liste Sessions qui affichait des lignes vides ou sautait tout en haut en revenant d'un autre menu (#315).
- Correction des formules mathématiques affichant brièvement une erreur pendant leur diffusion en continu.
- Correction de l'application restant vide lorsque le moteur ne pouvait pas démarrer ; une carte d'échec de démarrage s'affiche désormais.

## v1.4.5 - 2026-11-03

Cette version accélère les conversations Claude en cours, organise le panneau Sessions par projet et branche, et introduit les tableaux Studio, tout en améliorant la stabilité lors du travail en parallèle.

### Nouvelles fonctionnalités

- **Tableaux Studio** — Regroupez les créations Studio en tableaux depuis le menu de saisie et parcourez vos travaux passés avec recherche depuis la barre latérale gauche.
- **Projets dans Sessions** — Regroupe les sessions par projet dans le panneau Sessions, avec des sous-catégories pour chaque branche lorsqu'un projet en compte plusieurs.
- **Réglage de l'écran d'accueil** — Choisissez dans les réglages ce qu'ouvre une nouvelle fenêtre de bureau, démarrant par défaut une session sans projet sans accumuler d'onglets vides (#312).
- **Réponses Claude plus rapides** — Les conversations Claude en cours n'envoient désormais que les nouveaux messages après le premier tour, accélérant les réponses tout en revenant à un envoi complet si nécessaire.
- **Périphériques HID dans le navigateur intégré** — Les sites web dans le navigateur intégré peuvent désormais se connecter au matériel HID sélectionné (#250).
- **Actions de page dans Visualize** — Les agents peuvent désormais cliquer, taper et faire défiler dans les pages HTML ouvertes dans Visualize pour inspecter les interfaces directement.

### Modifications

- Modification du panneau Sessions pour démarrer des tâches via un bouton + dans l'en-tête et afficher les bots sous forme de lignes avec leur statut.
- Modification du Journal des requêtes pour afficher les durées en secondes, les modèles demandés et répondants pour les requêtes substituées (#306), ainsi que les tarifs catalogue de l'API d'abonnement.
- Modification des notifications en haut à droite pour signaler les installations, mises à jour de l'application, arrêts pour limite d'utilisation, connexions expirées et conversations non enregistrées.
- Modification des listes de tâches pour suivre les étapes en attente, en cours, terminées et abandonnées, empêchant une étape bloquée de faire passer l'anneau de progression au rouge.
- Ajustement des panneaux latéraux et de la galerie Studio pour partager un espacement cohérent, des styles d'état vide harmonisés et des fondus en haut et en bas.

### Corrections de bugs

- Correction des blocages, saccades ou plantages de l'application dus à des pics de mémoire lors d'opérations lourdes comme la recherche de code (#308).
- Correction de l'installation d'une mise à jour de l'application qui interrompait des tâches encore en cours d'exécution (#308).
- Correction du problème où Claude ignorait un message envoyé après un tour terminé sans réponse, en le prenant pour la sortie d'un outil.
- Correction des vérifications de worktrees en arrière-plan qui prenaient deux minutes sous Windows après chaque démarrage de l'application.
- Correction des mises à jour de plugins qui se terminaient silencieusement sans afficher de notification (#307).
- Correction des popovers de contexte masqués sur les écrans mobiles (#309) et des horodatages trop longs qui débordaient de leur colonne dans le Journal des requêtes (#310).
- Correction de l'appui sur `F2` dans la zone de saisie qui ne renommait pas la session active.
- Correction du décompte des résultats de recherche qui affichait des chemins absolus au lieu de chemins relatifs dans les dossiers contenant des chiffres et des tirets (#304).

## v1.4.4 - 2026-11-02

Ajout de l'onglet Journal des requêtes dans Utilisation, de panneaux latéraux en direct pour les sous-agents, de l'historique de navigation de session et d'options avancées pour les fournisseurs personnalisés.

### Nouvelles fonctionnalités

- **Journal des requêtes** — Ajout d'un onglet Journal des requêtes dans Utilisation filtrant par période, état et modèle, affichant jetons, coût, durée et statut (#300).
- **Panneau latéral des sous-agents** — Ajout de l'ouverture des sous-agents depuis la fenêtre Agents ou la liste de saisie ; se replie avec `Ctrl+B` et garde les sessions terminées lisibles.
- **Navigation dans les sessions** — Ajout de la navigation avant/arrière dans l'historique des sessions et emplacements d'éditeur via `Ctrl/Cmd+[` / `]`, `Alt+Left`/`Right` et boutons latéraux de la souris (#289).
- **Options de fournisseurs personnalisés** — Ajout de paramètres JSON avancés, d'en-têtes HTTP personnalisés et de stratégies de routage OpenRouter (Auto, Price, Speed, Latency) dans Réglages → Modèles (#231).
- **Raccourcis de zoom d'interface** — Ajout du réglage du zoom de l'interface de 85 % à 150 % par paliers de 5 % avec `Ctrl/Cmd+=`, `Ctrl/Cmd+-` et `Ctrl/Cmd+0` (#286).

### Modifications

- Ajustement de Computer Use pour transmettre les deltas d'éléments, réutiliser l'OCR et envoyer défilement et raccourcis en arrière-plan aux fenêtres Mixdog sans voler le focus.
- Modification de Mixy pour répondre directement à ce qu'elle peut résoudre seule, ne passer la main à un autre bot que s'il est nommé ou poursuit son travail, et déléguer sinon à des sous-agents.
- Synchronisation des questions de sessions déléguées entre chats, résolvant les deux cartes simultanément lors d'une réponse, fermeture ou expiration.
- Modification de la gestion de mémoire pour enregistrer automatiquement les préférences explicites et demander confirmation pour les entrées suggérées ou aux portées ambiguës.
- Modification de la mascotte du bot de bureau pour qu'elle n'apparaisse que lorsqu'elle est activée dans les réglages.
- Modification de la page Bots pour masquer le groupe Agents par défaut ; activez-le depuis le menu ⋯ de la page, vos choix antérieurs étant conservés.
- Ajustement de la liste de tâches au-dessus de la zone de saisie pour une lecture plus facile : la note de chaque élément apparaît désormais sur sa propre ligne en dessous.

### Corrections de bugs

- Correction des cartes de fin et lignes de progression dupliquées dans les chaînes de transfert, affichant désormais une seule carte et une seule ligne de progression par réponse.
- Correction des exécutions en arrière-plan (cycle de mémoire, recherche web) affichant leur prompt comme nom de session dans le Journal des requêtes ; elles affichent désormais leur action avec une étiquette Interne.
- Correction du lancement d'Explore qui échouait lorsqu'il était configuré uniquement avec un fournisseur de modèles OAuth (#301).
- Correction de l'échec des tâches lancées hors des dépôts Git lorsque les paramètres de worktree par défaut étaient actifs (#297).
- Correction de la suppression d'un plugin qui pouvait supprimer des fichiers externes via des liens dans son dossier, et résolution des erreurs de verrouillage `EPERM` sous Windows lors des mises à jour (#296).
- Correction des planifications et webhooks de bots archivés qui se déclenchaient en étant désactivés ou ne se réarmaient pas après restauration.
- Correction des commandes de terminal silencieuses en arrière-plan qui apparaissaient actives alors qu'elles étaient bloquées au-delà du seuil de progression.
- Correction du plantage du navigateur intégré lorsqu'une iframe était supprimée pendant l'exécution d'une commande active.
- Correction de Computer Use qui refusait les actions suivantes après une saisie de texte ou laissait les boutons de la souris enfoncés lors d'un arrêt d'urgence.
- Correction d'une session définitivement supprimée qui réapparaissait si l'application était fermée juste après.

## v1.4.3 - 2026-10-31

Ajout des paramètres Worktrees et du nettoyage des branches, remplacement des tâches Goal par des listes de tâches de session, et ajout de styles personnalisables pour la zone de saisie.

### Nouvelles fonctionnalités

- **Réglages Worktrees** — Ajout de Réglages → Worktrees avec l'utilisation du disque, les actions d'ouverture et suppression, et un nettoyage automatique après 15 worktrees ou 30 jours d'inactivité.
- **Actions de branches pour worktrees** — Ajout des actions Nouvelle branche, Nouveau worktree et Nettoyer au pied du menu des branches, avec surbrillance de recherche ; Nettoyer reste désactivé lorsqu'il n'y a rien à supprimer en toute sécurité.
- **Liste de tâches de session** — Ajout d'une liste de tâches de session remplaçant les tâches Goal, affichant la progression en direct et conservant tâches et objectifs à la fermeture.
- **Styles de zone de saisie** — Ajout des styles Simple, Standard et Détaillé dans les Réglages avec aperçu en direct, barre réactive et confirmation facultative des réponses (#270, #276).
- **Réglages de délégation** — Ajout d'une page Réglages → Délégation pour les instructions d'orchestration, et modification directe dans Style de sortie avec réinitialisation (#291).
- **Sous-agents exécuteurs de routines** — Ajout du choix d'un sous-agent exécuteur avec son propre modèle pour les tâches planifiées et les webhooks.
- **Importation Claude Desktop Cowork** — Ajout de l'importation de conversations depuis Claude Desktop Cowork, en listant les conversations favorites en premier (#283).
- **Liens de chemins dans le chat** — Ajout de l'ouverture de liens de chemins partout sur le PC depuis le chat : dossiers comme racine dans le panneau Fichiers et fichiers dans Visualize (#277).
- **Gestes sur images sur mobile** — Ajout du zoom par pincement, du panoramique et du double tapotement pour les images du chat et de Visualize sur smartphone (#275).
- **Utilisation des appels Fast** — Ajout d'une ligne dédiée à l'utilisation des appels Fast d'un modèle, avec des tableaux adaptés aux écrans de smartphones (#288).
- **Cycle de vie automatique des sessions** — Ajout de l'archivage automatique des sessions inactives après 7 jours et de leur suppression après 90 jours pendant les périodes d'inactivité.
- **Pause des notifications sur PC actif** — Ajout de la mise en pause des notifications push sur smartphone pendant que vous utilisez activement ce PC.

### Modifications

- Les lignes d'activité des outils regroupent désormais les opérations répétitives sous des étiquettes numérotées, comme « Gestion des worktrees ×4 ».
- Les paramètres et instructions modifiés n'importe où s'appliquent désormais au tour suivant sans redémarrer les sessions ni invalider le cache de prompts.
- La recherche web se charge désormais immédiatement sans étape d'appel différé d'outil, ce qui accélère les requêtes.
- Le balayage pour fermer le navigateur distant sur smartphone ne fonctionne plus que depuis le bord gauche pour éviter les fermetures accidentelles lors des interactions.
- L'affichage de l'utilisation des jetons par l'agent dans la zone de saisie se met désormais à jour environ une seconde après chaque appel au modèle.
- Le ramasse-miettes en période d'inactivité nettoie désormais aussi la mémoire tampon externe, réduisant l'empreinte mémoire du démon.
- Modification de la limite de temps d'un Goal pour n'être qu'un plafond maximal ; les agents se terminent dès le travail vérifié au lieu d'occuper toute la période, et suppression de `--time-mode`.

### Corrections de bugs

- Correction de la perte de tours non enregistrés après un plantage ou un redémarrage grâce au transfert durable des tours et à la récupération par points de contrôle.
- Correction du plantage du moteur de rendu sur ordinateur au relâchement de la souris après une sélection de texte par glisser.
- Correction du changement de session qui reconstruisait les transcriptions ou rejouait les animations en maintenant montées les conversations récentes.
- Correction des objectifs bloqués qui comptaient le temps d'inactivité dans leur budget, répétaient les alertes ou remplaçaient un objectif sans confirmation.
- Correction de l'expiration des connexions aux connecteurs après une heure en demandant des jetons de rafraîchissement et prévention des échanges de comptes (#285).
- Correction de l'échec des mises à jour de plugins sous Windows avec des erreurs de verrouillage de fichier `EPERM` lors du renommage de dossiers (#284).
- Correction des échecs d'installation causés par la suppression des scripts d'onnxruntime-node pendant le nettoyage des embeddings (#282).
- Correction du blocage du service de mémoire au démarrage dû à des verrous PostgreSQL orphelins après l'arrêt inattendu d'un processus (#278).
- Correction de l'échec de reCAPTCHA et des widgets d'authentification dans le navigateur intégré en accordant un accès au stockage compatible Chrome.
- Correction des rapports de sous-agents qui ne parvenaient pas à l'agent Lead en cas d'interruption par des rappels, des entrées en file ou des erreurs ultérieures.
- Correction de Computer Use qui redémarrait l'hôte de saisie lors de lectures d'écran lentes et signalait des observateurs défaillants lors de courtes pauses de saisie.
- Correction de la recherche mémorielle qui perdait les mots de contenu coréens dans les requêtes mixtes et optimisation de la recherche de termes exacts.
- Correction des liens web et des onglets de navigateur diffusés sur smartphone qui ne s'adaptaient pas aux écrans mobiles ou ne s'ouvraient pas dans Visualize.
- Correction du chevauchement des sélecteurs de couleur avec leurs descriptions dans les fenêtres étroites et protection contre l'écrasement des instructions (#287).
- Correction de l'exécution de `npm ci` dans un worktree qui vidait le `node_modules` du checkout principal ; chaque worktree installe désormais ses propres dépendances.
- Correction du renvoi d'une tâche dont le démarrage a échoué (comme dans des dossiers sans prise en charge des worktrees) qui répétait « could not be resumed » jusqu'au redémarrage (#279).
- Correction des outils Git et documents Office qui échouaient sous Windows lorsque le chemin du dossier temporaire de session devenait trop long.
- Correction de l'absence du contrôle d'effort de raisonnement sur les modèles Vertex AI Gemini 4 Argon et Gemini 3.8 Flash ; le choix (Faible, Moyen, Élevé) s'affiche désormais et est envoyé avec la requête (#292).

## v1.4.2 - 2026-10-29

Amélioration du harnais d'agents avec Explore, un agent dédié à l'exploration, et une vérification renforcée grâce à la compétence Test Suite, ainsi que la prise en charge de Vertex AI et de plusieurs comptes par connecteur.

### Nouvelles fonctionnalités

- **Explore** — Ajout d'un agent d'exploration facultatif en lecture seule auquel Lead peut confier plusieurs questions sur le code en une fois ; choisissez son modèle dans Workflows → Agents intégrés.
- **Compétence Test Suite** — Ajout d'une compétence intégrée pour écrire, exécuter, diagnostiquer et nettoyer les tests d'un projet.
- **Vertex AI** — Ajout de Vertex AI avec les modèles Gemini, Claude et ouverts, avec connexion par clé de compte de service, identifiants gcloud ou clé API en mode express (#249).
- **Plusieurs comptes par connecteur** — Possibilité d'associer plusieurs comptes à un même connecteur ; les agents utilisent le dernier compte utilisé, sauf si vous en précisez un autre.
- **Clés et en-têtes de fournisseur personnalisé** — Ajout de clés API de secours qui prennent le relais lorsqu'une clé atteint son quota, et d'en-têtes HTTP personnalisés sur chaque requête (#233, #239).
- **Autorisations des outils de connecteur pour les bots** — Ajout des choix Auto, Approbation requise et Désactivé par outil pour chaque connecteur dans le profil d'un bot (#264).
- **Approbation depuis le bot à l'écran** — Ajout de la demande et des boutons Autoriser et Refuser directement dans la bulle du bot affiché à l'écran.
- **Arrêt de toutes les commandes en arrière-plan** — Ajout de `/stop` pour arrêter toutes les commandes en arrière-plan d'une session, ainsi que de `/shells` et `/mcp login` sur l'application de bureau.

### Modifications

- Les agents corrigent désormais la cause d'une vérification en échec au lieu de la relancer, d'augmenter son délai d'expiration ou de l'ignorer.
- Les points réguliers des bots et le préchauffage du cache de prompts sont désormais désactivés par défaut.
- L'application de bureau et le CLI suivent désormais le proxy système, avec application des scripts PAC et des exceptions par adresse sur ordinateur, tout en gardant un accès direct pour les hôtes locaux et du réseau local (LAN).
- Les lignes d'activité des outils n'affichent désormais le temps écoulé que pendant l'exécution d'une commande.
- Lorsqu'un agent est arrêté parce qu'il semble ne plus avancer, il enregistre désormais une ligne `stall_abort` dans `history/tool-failures.jsonl`, afin de pouvoir signaler un arrêt injustifié.
- Git sous Windows lance désormais `git.exe` directement et enregistre les modifications d'un tour avec moins de processus, ce qui accélère les tours, Annuler/Réappliquer et les appels à l'outil git.

### Corrections de bugs

- Correction de l'arrêt des commandes sous Windows : les processus enfants continuaient de tourner après Arrêter, Libérer quand même, un délai d'expiration ou la fermeture d'une session, une commande en arrière-plan pouvait se bloquer à l'arrêt, et un processus plus ancien sans rapport pouvait être pris à tort pour un processus résiduel (#259). Chaque commande s'exécute désormais dans son propre job Windows ; `MIXDOG_SHELL_ALLOW_BREAKAWAY=1` permet à une commande de lancer des processus en dehors de celui-ci.
- Correction d'un salon de groupe qui répétait « n’a pas pu répondre » pour chaque bot une fois la limite d'utilisation atteinte ; il s'arrête désormais une seule fois en indiquant la raison.
- Correction des vues de session : impossibilité de remonter jusqu'au premier message dans les sessions longues ou compactées, affichage de « Session indisponible » pendant que d'autres sessions envoyaient de volumineuses mises à jour, et ouverture de la page Bots au lieu de la discussion depuis le tiroir Sessions sur téléphone.
- Correction de l'échec d'importation des conversations Codex conservées uniquement sous forme de fichiers compressés (#262).
- Correction de la connexion à un connecteur qui répétait l'erreur « Unrecognized client_id » lorsque le service avait oublié l'enregistrement de Mixdog (#269).
- Correction des URL de connexion longues tronquées dans la TUI, et ajout de `Ctrl+Y` pour les copier (#261).
- Correction de la saisie vocale qui ne démarrait pas et de l'échec de l'enregistrement des paramètres ou des sessions sur les PC Windows très sollicités.
- Correction des cellules de tableau contenant du chinois ou du japonais qui faisaient déborder le tableau de son cadre.
- Correction de l'absence du choix du niveau de service (Standard, Flex, Priority) sur les modèles Vertex AI, et de l'interruption après une minute des requêtes Flex en file d'attente (#271).
- Correction d'un problème où un seul échec de lecture de la progression bloquait le minuteur d'activité et faisait arrêter l'agent à tort comme s'il n'avançait plus.
- Correction de `verify` dans Computer Use qui abandonnait au bout de 2 secondes indépendamment de `timeout_ms`, et attendait inutilement lorsque le texte d'une fenêtre exécutée avec des privilèges élevés ne pouvait pas être lu (#274).

## v1.4.1 - 2026-10-27

Correction de la connexion via SSH, des échecs de configuration de l'accès au PC et de l'arrêt des agents sur les modèles Anthropic, et ajout d'un commutateur de vue pour les onglets Visualize côte à côte.

### Nouvelles fonctionnalités

- **Connexion sans navigateur** — Ajout de la connexion par code d'appareil pour ChatGPT et Grok, avec l'URL ou le code de connexion affiché dans le panneau TUI via SSH ou en l'absence d'écran (#242).
- **Commutateur de vue Visualize** — Ajout d'un commutateur de vue à la pastille de zoom d'un onglet Visualize côte à côte, afin d'afficher les deux volets ou un seul à la fois.
- **Installation d'APK depuis le chat** — Ajout de l'ouverture d'un APK téléchargé dans le programme d'installation de package Android plutôt que dans la feuille de partage (#241).

### Modifications

- Modification des bots pour joindre un autre bot par son bot id lors d'un envoi, d'une lecture ou d'une vérification.
- Modification de la barre latérale, des points de non-lu et du lancement des agents pour répondre plus rapidement avec de longues listes de sessions.

### Corrections de bugs

- Correction de l'échec de la configuration de l'accès au PC sur les ordinateurs dont la racine du lecteur comporte une autorisation d'héritage uniquement, avec affichage de la raison pour laquelle une approbation ne s'est pas terminée (#251).
- Correction des agents sur les modèles Anthropic qui étaient arrêtés pour cause d'inactivité pendant qu'ils réfléchissaient ou écrivaient un fichier volumineux (#248).
- Correction des agents sur des routes Responses personnalisées qui devenaient inactifs avant leur première sortie (#244).
- Correction de Computer Use, Browser Use et des rappels de connexion qui échouaient avec l'erreur « bad port » sur certains PC.
- Correction du choix d'un modèle principal chez le fournisseur d'un modèle de secours qui échouait avec « duplicate route provider ».
- Correction du basculement automatique vers un modèle de secours qui envoyait tous les outils MCP en même temps.
- Correction des conversations Claude et Codex importées qui perdaient l'historique initial, les titres ou les pages, et affichage de leur utilisation d'outils sous forme de lignes d'activité réduites (#245).
- Correction des worktrees orphelins qui subsistaient et de la branche par défaut qui était intégrée dans un worktree géré (#247).
- Correction d'un bot qui apparaissait toujours comme actif après la fin de son travail délégué, et de l'absence du point d'achèvement sur une session compactée.
- Correction du cache de prompts qui était reconstruit après une requête interrompue ou un redémarrage.
- Correction d'un tableau ou d'un bloc de code à la fin d'une réponse qui perdait sa bordure inférieure, et des tableaux étroits sur mobile qui perdaient l'espacement entre cellules.

## v1.4.0 - 2026-10-27

Amélioration du travail à distance depuis votre téléphone avec Browser Use et Computer Use, et optimisation de l’environnement des agents pour ignorer les vérifications redondantes et terminer le travail plus rapidement.

### Nouvelles fonctionnalités

- **Écran du PC à distance** — Ajout de l’affichage et du contrôle de l’écran de votre PC depuis votre téléphone via une connexion WebRTC directe avec touches spéciales et pastille d’état sur le PC.
- **Accès au PC** — Ajout d’un accès optionnel aux invites d’administration, à l’écran de verrouillage et à `Ctrl`+`Alt`+`Del` depuis votre téléphone, approuvé une fois lors de la configuration de Computer Use ou avec votre mot de passe Windows.
- **Vue en direct du navigateur** — Ajout de la diffusion du navigateur intégré sur votre téléphone via WebRTC, adaptant les pages prises en main à votre écran avec saisie directe depuis votre clavier mobile.
- **Contrôles des notifications** — Ajout des paramètres de notification par appareil, de la mise en sourdine des conversations, des heures de tranquillité et des notifications d’erreur sous Réglages → Notifications, avec Autoriser sur les notifications d’approbation (#221, merci à @dislight1123).
- **Tâches déléguées par des bots** — Ajout d’une ligne en direct par travail sous la réponse pour les tâches qu’un bot délègue, affichant la progression et vous permettant de répondre aux questions dans la discussion.
- **Identifiants enregistrés** — Ajout de la connexion automatique avec identifiants enregistrés et codes à usage unique sous Réglages → Authentification, sans que le modèle ne voie jamais les secrets.
- **Importation des identifiants Chrome** — Ajout de l’importation des identifiants enregistrés de Chrome, y compris ceux chiffrés récents liés aux applications, dans la page Identifiants repensée avec un bouton pour enregistrer/rester connecté.
- **Connexion depuis votre messagerie** — Ajout de l’ouverture des liens de connexion et du remplissage automatique des codes issus de votre messagerie vérifiée, avec mémorisation du fournisseur d’identité utilisé par chaque site.
- **Identifiants enregistrés dans Chrome et Edge** — Ajout du remplissage automatique des identifiants enregistrés dans votre propre navigateur Chrome ou Edge par Computer Use, sans les exposer au modèle.
- **Préchauffage du cache d’instructions** — Ajout du préchauffage automatique du cache d’instructions pour les modèles Anthropic sous Réglages → Contexte, apprenant vos habitudes de retour et préchauffant les bots avant les exécutions planifiées.
- **Davantage de connexions Google** — Ajout de la connexion de comptes Google supplémentaires à Gmail, Calendar et Drive, avec choix du compte par requête et invite de connexion claire.

### Modifications

- Modification des agents pour vérifier en une seule fois après toutes les modifications plutôt qu’au milieu d’une tâche, exécuter conjointement les appels d’outils indépendants et garder les mises à jour de progression concises.
- Réorganisation de Réglages en quatre sections : Essentiel, Comportement de l’IA, Intégrations et Assistance.
- Modification du menu Sessions pour vous permettre de choisir les sections de la barre latérale à afficher.
- Modification de la saisie, du changement de session et d’onglet, de la Recherche, des Réglages, des panneaux latéraux, du terminal et de Modifications pour s’ouvrir instantanément, avec des animations d’état plus fluides.
- Modification des approbations des sessions déléguées par des bots afin qu’elles apparaissent dans chaque discussion en attente, avec le même libellé et les mêmes raccourcis sur chaque carte d’approbation.
- Modification des lignes de sessions et de bots pour afficher un triangle ambré pour une attente d’approbation, une icône de point d’interrogation pour une question, et le décompte des travaux en attente.
- Modification des sessions de tâches des bots et des sous-agents pour porter leur propre point d’élément non lu, marqué comme lu conjointement avec la discussion à laquelle ils rapportent.
- Modification du téléphone jumelé pour lire, prévisualiser, télécharger et ouvrir les fichiers de la même manière que le PC.
- Modification du sélecteur de fichiers `@` pour classer d’abord les chemins peu profonds, s’ouvrir avec les travaux récents et trouver des fichiers dans les dossiers liés (#228, merci à @reeves-ai-lch).
- Modification de Visualize pour ouvrir des pages depuis n’importe quel dossier local, en nommant les pages d’index d’après leur dossier.
- Modification de la fenêtre contextuelle d’utilisation et du rail d’utilisation épinglé pour afficher chaque limite sous la forme d’une ligne au-dessus d’une barre pleine largeur.
- Modification de l’outil shell pour accepter un répertoire de travail facultatif et refuser les pauses de 2 secondes ou plus.
- Modification des exécutions de terminal d’agent et des pages de navigateur pour afficher leur onglet sur le PC et les appareils jumelés, ouverts directement depuis les lignes de transcription.
- Modification de Browser Use pour plafonner le nombre de pages en arrière-plan par session et les fermer une fois un tour terminé.
- Modification des attentes de nouvelle tentative pour afficher une raison fixe et un compte à rebours en direct plutôt que le texte brut de l’erreur.
- Modification des discussions de bots pour ne plus afficher de carte de fichiers modifiés sous une réponse, séparer les messages distants et partager une seule ligne pour le relais et l’heure.
- Modification de la liste des langues pour afficher le coréen sous son propre nom.
- Modification du point régulier de Mixy pour s’exécuter par défaut toutes les heures, avec un intervalle sélectionnable sous Réglages → Bots.
- Modification de l’application mobile pour se connecter directement à votre PC lorsque le réseau le permet, en basculant automatiquement sur le relais.
- Modification des panneaux latéraux pour partager une même largeur, réglable de 280 à 1160 pixels.
- Ajustement du dock latéral sur téléphone pour se fermer en balayant n’importe où sur le panneau, avec des animations plus fluides pour les lignes du tiroir et les scintillements du texte.

### Corrections de bugs

- Correction de la perte de disposition des volets scindés lors de la réinitialisation du stockage local de l’application.
- Correction du décalage des bordures, séparateurs et couleurs des panneaux lors de l’ouverture ou de la fermeture d’un panneau latéral.
- Correction du contenu du tiroir mobile qui disparaissait pendant son animation de fermeture.
- Correction du bot épinglé qui quittait l’extrémité droite de la zone de saisie après la fermeture d’un panneau latéral, et des discussions qui descendaient d’une ligne à l’ouverture.
- Correction de la ligne d’un bot qui ne tournait pas ou n’affichait pas de point de non-lu pendant l’exécution de ses sessions de tâches.
- Correction du clic sur une notification de bureau qui laissait la barre latérale sur la session précédente ou ne faisait rien lorsque la fenêtre était masquée.
- Correction de la réponse à une carte de question à la fin d’une discussion qui empêchait la transcription de suivre la réponse.
- Correction des sessions de tâches créées avec un modèle explicite qui échouaient avec « service is not defined ».
- Correction du point régulier de Mixy qui s’exécutait alors que vous utilisiez encore l’application de bureau.
- Correction de Computer Use qui écrivait dans des fenêtres passant au premier plan toutes seules et dans des champs en lecture seule ou désactivés.
- Correction des mots de passe enregistrés de plus de 4 096 caractères qui étaient tronqués, et des secrets de moins de quatre caractères qui apparaissaient non masqués dans les discussions.
- Correction de la perte d’une tentative en file d’attente pour un tour ayant échoué, ainsi que du choix de compétence d’une routine après un redémarrage (#229, merci à @22nsuk).
- Correction de la reprise automatique de quota par SSH qui lisait le quota du serveur au lieu de celui du PC lorsque le PC détenait la session connectée (#232, merci à @22nsuk).
- Correction de `Option`+`Left`/`Right` qui ne déplaçait pas le curseur mot par mot dans les champs de texte sous macOS (#230, merci à @wudys).
- Correction de la sélection de contexte d’un profil d’agent qui n’était pas conservée (#226, merci à @22nsuk), et de l’échec de Cursor lors de conflits de contexte stocké (#225, merci à @22nsuk).
- Correction d’une session de tâche en attente marquée comme bloquée et d’un compte de connecteur désactivé qui ne pouvait pas être réactivé.
- Correction de la perte de nouvelle tentative lors d’une erreur de session expirée, et du panneau de navigateur affichant une page vierge après la fermeture de son dernier onglet.
- Correction du clic sur une pièce jointe dans une conversation longue ou compactée qui échouait avec « This conversation has no such attachment. ».
- Correction du panneau d’agent sur mobile affichant un titre Profil en double au-dessus de ses propres onglets.
- Correction de la vue Modifications du panneau latéral intitulée Profil après qu’un profil de bot y a été ouvert en dernier.
- Correction de la liste des sessions et de la discussion sur téléphones Android qui se figeaient après un défilement rapide puis sautaient.
- Correction des en-têtes de section de la barre latérale qui restaient en surbrillance après un clic, et de leur indicateur de chargement masqué alors que le bouton de menu apparaissait.
- Correction du compactage d’une conversation qui supprimait les compétences et règles actuelles au lieu de les reconstruire depuis les sources actives.
- Correction de Mixy apparaissant d’elle-même après un échec de la vérification au démarrage, lisant les points réguliers puis disparaissant (#243, merci à @Jichiro-S).
- Correction des sessions existantes qui ignoraient les paramètres de compactage actuels et des bifurcations qui se compactaient trop tôt (#237, merci à @22nsuk; #238, merci à @skywhale345).
- Correction des bots vous demandant dans la discussion de résoudre un CAPTCHA ou une étape de connexion au lieu de vous transmettre la page.

## v1.3.5 - 2026-10-24

Ajout des réactions emoji, des vérifications régulières et des connexions aux modèles sur serveur SSH, avec des connecteurs Google vérifiés, des balayages de volets sur téléphone et des correctifs étendus.

### Nouvelles fonctionnalités

- **Réactions emoji** — Ajout des réactions emoji des bots sur les messages des utilisateurs avec un bouton d'activation dans Réglages → Général → « Réactions ».
- **Vérifications régulières** — Ajout de revues en arrière-plan toutes les 30 minutes sous Réglages → Profil, où votre bot principal vérifie les sessions actives et ne se réveille que si quelque chose nécessite votre attention.
- **Connexions serveur SSH** — Ajout de l'exécution de modèles en utilisant les propres identifiants de fournisseurs d'un serveur SSH et de la configuration d'un fichier de clé privée lors de la connexion (#204).
- **Connecteurs Google** — Ajout de connecteurs intégrés pour Google Agenda et Drive avec connexion vérifiée, nécessitant toutes les autorisations et conservant Gmail avec des mots de passe d'application.
- **Navigation par balayage sur téléphone** — Ajout du balayage horizontal n'importe où sur le téléphone pour ouvrir la liste des sessions ou le dock de fichiers.

### Modifications

- Modification des aperçus Office pour s'afficher via Microsoft Office en l'absence de LibreOffice, détecter immédiatement les installations et demander le mot de passe des fichiers protégés.
- Modification des planifications, bots, salons et sessions Lead pour permettre leur renommage depuis leurs menus, tout en préservant les heures d'exécution ponctuelles.
- Modification du stockage des secrets Linux pour basculer sur des fichiers locaux protégés lorsqu'aucun trousseau de clés n'est disponible, en expliquant pourquoi les clés ne peuvent pas être lues (#204).
- Modification des discussions de bots pour afficher les échanges avec d'autres sessions de façon intégrée, un clic sur la bulle du bot principal la fermant.
- Modification de l'application pour s'ouvrir plus rapidement en affichant la discussion et la liste des sessions avant le chargement des agents, et le retour à une session récente l'affiche désormais instantanément.

### Corrections de bugs

- Correction des bots de salon désactivés qui continuaient à prendre des tours, en les nommant clairement lorsqu'ils sont interpellés (#215).
- Correction des fiches d'approbation qui volaient le focus pendant la saisie dans le Composer, et affichage d'un indicateur d'attente d'approbation du navigateur dans la liste des sessions sur téléphone.
- Correction des sorties d'outils volumineuses sur téléphone qui ne se chargeaient pas via Afficher la sortie complète, et des discussions ouvertes bloquées sur les squelettes de chargement.
- Correction du passage d'une session à l'autre qui envoyait un brouillon du Composer en cours au mauvais chat (#217).
- Correction de la fermeture inattendue des menus contextuels et de lignes lors de la mise à jour d'un agent en arrière-plan ou du défilement de la transcription.
- Correction de la connexion automatique du navigateur qui échouait lors de défis CAPTCHA ou de crashs de workers, en maintenant une identity de navigateur cohérente lors des vérifications Cloudflare.
- Correction des paires de substitution d'emojis corrompues provoquant l'échec des requêtes de modèles, et isolation des fenêtres de quota complet afin de ne bloquer que les modèles affectés (#209).
- Correction des agents terminés marqués comme annulés lors de leur fermeture, et possibilité de modifier les définitions directement sur place (#211, #216).

## v1.3.4 - 2026-10-23

Correction du défilement sur téléphone qui s’arrêtait ou sautait, des listes de modèles omettant les modèles des fournisseurs, et des tableaux qui tremblaient lors de la diffusion d’une réponse.

### Corrections de bugs

- Correction d’un balayage rapide sur Android qui s’arrêtait à mi-chemin dans la liste des sessions, y compris juste après être revenu dans l’application.
- Correction du défilement vers le haut dans une discussion sur Android qui saccadait ou sautait en cours de route.
- Correction des tableaux qui tremblaient latéralement pendant la diffusion d’une réponse dans une discussion de code.
- Correction de l’action Stop d’un salon qui manquait la réponse, l’approbation ou le message d’un membre s’étant terminé juste après (#201).
- Correction des options choisies sur une carte de questions qui étaient perdues lors d’une réponse depuis la zone de saisie (#202).
- Correction de l’échec du démarrage d’un sous-agent lorsque son modèle était spécifié par son nom affiché (#203).
- Correction des agents qui demandaient de fermer leurs sous-agents terminés au lieu de les fermer eux-mêmes.
- Correction des listes de modèles dans l’éditeur d’agents, le profil de bot et la zone de saisie qui n’affichaient pas les modèles d’OpenCode Go, d’OpenRouter et d’autres fournisseurs (#205).

## v1.3.3 - 2026-10-22

Ajout d’un paramètre d’heure au format 12/24 heures, des pièces jointes Office aux anciens formats et du repli des longs collages, avec un défilement plus fluide sur téléphone, un compactage plus stable et des correctifs étendus pour les salons et les bots.

### Nouvelles fonctionnalités

- **Format de l’heure** — Ajout de Réglages → Général → « Format de l’heure » (téléphone : Réglages → Affichage) pour afficher les heures au format Système, 12 heures ou 24 heures.
- **Anciennes pièces jointes Office** — Ajout de l’envoi de fichiers `.xls`, `.doc` et `.ppt` ; ils sont convertis via LibreOffice lorsque la fonctionnalité Office est installée (#163).
- **Longs collages** — Ajout du repli des collages de plus de 1 000 caractères dans la zone de saisie, et des messages envoyés de plus de 20 lignes derrière « Afficher plus » (#186).
- **Tout le monde dans un salon** — Ajout de `@all` pour s’adresser à tous les membres d’un salon, et de la possibilité de nommer un membre d’un salon depuis une autre session pour le joindre (#164, #180).
- **Nouvelle tâche sans projet** — Ajout de `Ctrl+Alt+N` pour ouvrir une nouvelle tâche non liée à un projet (#185).
- **Tous les comptes d’utilisation** — Ajout du déploiement de tous les comptes connectés dans le panneau d’utilisation et la barre latérale d'activité.
- **Entrée d'images par modèle** — Ajout d’un choix Auto/Activé/Désactivé pour « Entrée d'images » sur chaque modèle de fournisseur personnalisé (#191).
- **Barre d'objectifs** — Ajout d’un anneau de progression, d’une barre compacte affichant uniquement le décompte et d’une confirmation d’arrêt intégrée à la barre d'objectifs.

### Modifications

- Modification de la liste des sessions pour masquer les sous-agents et les sessions archivées ; les sessions de sous-agents inactives sont archivées après 3 jours et supprimées après 30 (#165).
- Modification du changement de modèle d’un bot pour qu’il s’applique à ses discussions ouvertes dès le tour suivant (#166).
- Modification des approbations de bot pour ne demander confirmation que dans les discussions propres au bot, les membres d’un salon suivant les règles de leur discussion d’origine (#167).
- Modification de l’apparence de Mixy avec les deux oreilles tombantes et une queue épaisse à l’extrémité plus claire.
- Remplacement de la position du bot principal par un menu déroulant unique dans Réglages, ajout d’un placement libre et affichage de sa photo téléversée (#178, #179).
- Modification des sessions d’agent dans la barre latérale pour n’afficher que le nom du modèle, et de la session de tâche d’un bot pour s’afficher sous la forme d’une seule carte de résultat.
- Modification des réponses de code pour apparaître mot à mot, avec les groupes d’outils terminés nommés au passé et la ligne d’état en dernier.
- Modification des fournisseurs personnalisés pour afficher leur nom enregistré dans les sélecteurs de modèles, l’utilisation, les workflows et les notifications.
- Modification des connecteurs comportant plusieurs comptes, comme trois comptes Gmail, pour s’afficher sur une seule ligne avec une seule icône.
- Modification de l’appui sur une notification pour ouvrir la session sur son message le plus récent.
- Modification des onglets de navigateur sur téléphone pour s’associer directement au lieu d’afficher le guide d’ajout à l’écran d’accueil.
- Remplacement de l’icône de notification Android par le symbole Mixdog.

### Corrections de bugs

- Correction du défilement vers le haut sur téléphone qui s’arrêtait à mi-chemin ou sautait lors du chargement des messages plus anciens.
- Correction des touchers et glissements qui n’atteignaient pas le panneau du navigateur lors de l’utilisation de Mixdog à distance depuis un iPhone ou un iPad.
- Correction de la perte des rapports d’agent, des résultats d’outils et des outils MCP tardifs après le compactage d’une conversation.
- Correction de la conversation qui cessait de suivre une longue réponse ou qui interrompait le suivi lorsqu’un texte était touché.
- Correction du point de non-lu qui restait sur une discussion en cours de lecture dans un panneau latéral.
- Correction de la modification d’un message précédent qui supprimait ses pièces jointes, et des retours en arrière qui ignoraient l’historique ultérieur (#186).
- Correction des conversations ouvertes qui ne détectaient pas les agents activés ou désactivés (#184).
- Correction des réponses qui s’arrêtaient à la limite de sortie et d’une évaluation de l’effort de raisonnement défaillante qui restait bloquée (#183).
- Correction d’un bot supprimé qui continuait son travail dans les salons et les conversations (#180).
- Correction des bots contournant la limite de communication entre bots en passant par des tâches en arrière-plan.
- Correction d’une sauvegarde des réglages échouée qui écrasait prématurément de bonnes sauvegardes (merci à @22nsuk).
- Correction de Windows Computer Use perdant des éléments d’écran pendant une capture instantanée (#173, merci à @22nsuk).
- Correction du tri de mémoire rejetant les réponses du classificateur listant des plages de lignes (#170, merci à @134634623).
- Correction de l’indexation (staging) des modifications Git dans les fichiers qui ne sont pas en UTF-8 (#177).
- Correction de la mascotte qui ne s’affichait pas lorsque son image n’avait pas de dimensions.

## v1.3.2 - 2026-10-21

Ajout des thèmes et des skins photo, de la superposition du bot principal et du basculement de workflow et de mode de délégation en pleine conversation, avec signature de code Windows et des correctifs étendus pour le compactage, les approbations et les pièces jointes.

### Nouvelles fonctionnalités

- **Thèmes** — Ajout de Réglages → Thème pour choisir Système, Sombre ou Blanc, l’un des quatre skins photo animés, votre propre photo ou une courte vidéo, ainsi que la police et la taille du texte sur un seul écran.
- **Superposition du bot principal** — Ajout du bot principal placé au-dessus du Composer de l’application PC, affichant les réponses dans une bulle qui fait défiler les pages des réponses longues d’elle-même ; cliquez dessus pour envoyer un message, ou faites un clic droit pour la taille, l’épinglage de position et les réglages. À choisir dans Réglages → Bots.
- **Modèles de secours** — Ajout de modèles de secours pour Lead, le bot principal et les profils de bots, passant au modèle suivant lorsque l’un atteint sa limite d’utilisation.
- **Changement de workflow et de délégation** — Ajout du basculement du workflow et du mode de délégation depuis le menu de modèles pendant une conversation ; s’applique dès le prochain tour à cette seule conversation.
- **Compactage intelligent** — Ajout de Réglages → Contexte → « Modèle de résumé de compactage » avec Intelligent, Maintainer ou Modèle de la conversation. Intelligent est la valeur par défaut.
- **Base de raisonnement automatique** — Ajout de Réglages → Général → « Base de raisonnement automatique » pour choisir le niveau de référence autour duquel Auto s’ajuste.
- **Génération d’images** — Ajout de la génération d’images dans Studio avec les modèles d’image OpenRouter et NanoGPT.
- **Position du panneau latéral** — Ajout d’une option dans Réglages → Général pour placer le panneau latéral à droite, en bas ou automatiquement.
- **Disposition de la page des bots** — Ajout du glisser-déposer pour réorganiser les bots, de l’affichage ou du masquage du bot principal, des bots, salons et agents depuis le menu `…`, et d’un emplacement unique pour les tâches en cours.

### Modifications

- L’installateur et l’application Windows sont désormais signés avec un certificat de code, réduisant les alertes de sécurité Windows et les faux positifs antivirus.
- Les approbations de browser-use passent des fenêtres de l’OS à des cartes d’approbation dans le chat, et les téléversements de fichiers demandent désormais confirmation.
- Les cartes d’approbation affichent désormais le bot demandeur et une question sur une ligne, se déclinent en un clic et ne se déclinent jamais d’elles-mêmes pendant l’attente.
- Les demandes d’approbation des sous-agents apparaissent désormais aussi dans le chat principal, avec « Ouvrir la session » pour y accéder directement.
- Les profils de bots listent désormais les éléments définis sur « Toujours autoriser » et permettent de rétablir chacun avec « Demander à nouveau ».
- Les programmations et webhooks demandent désormais confirmation une seule fois lors de l’enregistrement et plus pendant l’exécution ; les paiements et suppressions définitives ne s’exécutent jamais sans surveillance.
- Un téléphone associé ne peut désormais que restreindre, jamais étendre, les autorisations et connecteurs des bots.
- Un bot désactivé reste présent sur la page des bots comme « Désactivé » afin de pouvoir être réactivé, et peut être masqué de la barre latérale séparément (#153).
- Les sous-agents se déploient désormais en cliquant sur l’avatar ou par un clic droit sur « Afficher les sous-agents » plutôt que par une flèche.
- Le sélecteur de modèles retire l’interrupteur « Raisonnement automatique » et place Auto en tête de la liste d’effort.
- Le sélecteur de modèles s’ouvre désormais juste sous sa ligne, et les fournisseurs personnalisés affichent le nom que vous leur avez donné.
- Ajustement des salons de bots pour que les bots échangent naturellement plutôt que d’approuver systématiquement l’avis des autres ; sans modèle Maintainer, chaque bot mentionné répond une fois.
- Les messages de bot à bot affichent désormais le bot émetteur et récepteur, et les allers-retours entre bots sont limités à trois échanges.
- Les notifications de réponse de bot sur PC et téléphone utilisent désormais le nom du bot ou du salon comme titre.
- Le bouton Git de la zone de saisie ouvre désormais l’onglet Git, où « Créer une PR », « Valider · pousser » et « Créer le commit » disposent chacun de leur propre bouton « Exécuter ».
- La carte de fin de tâche n’affiche désormais que les miniatures des fichiers liés dans la réponse ou ouverts dans le panneau latéral.
- Modification du défilement pour que la vue ne bouge que lorsque vous faites défiler et suive à nouveau les nouvelles réponses dès que vous atteignez le bas ; les réponses longues arrivant d'un coup débutent dès leur première ligne.
- Un serveur MCP lent retarde la première réponse de 3 secondes au maximum ; les outils connectés ultérieurement sont disponibles dès le prochain tour.
- Modification des réponses en streaming pour qu’elles apparaissent par petites étapes avec un bref fondu sur les nouveaux mots, afin que le texte n’apparaisse plus par blocs.
- Ajout de l’épinglage des agents sur la page des bots depuis le menu du clic droit, et de « Conserver les agents terminés » dans le menu `…` pour 1 heure, 1 jour, 7 jours ou Toujours.
- Ajout de « Illimité » pour le nettoyage automatique des sessions inactives.
- Ajustement de la ligne de jetons et de coût dans la fenêtre de l’agent pour réserver sa place dès le début, évitant tout décalage visuel.
- Ajustement des instructions de l’outil setup pour que l’IA puisse définir la ligne de déclenchement (`when_to_use`) lors de la création ou modification d’une compétence.

### Corrections de bugs

- Correction des discussions Anthropic avec une grande image ou un PDF volumineux échouant à répétition avec « attachmentReference: Extra inputs are not permitted ».
- Correction de l’attachement de plusieurs PDF bloquant le chat par dépassement de contexte ; les pièces jointes volumineuses restent sur ce PC et seules les parties requises sont lues (#150).
- Correction du texte enrichi copié depuis Word, Excel ou un navigateur attaché sous forme d’image (#135).
- Correction des pièces jointes non envoyées disparaissant après avoir visité une autre session (#139).
- Correction du modèle et de l’effort de raisonnement de Lead changeant à chaque ouverture d’une nouvelle tâche (#149).
- Correction de Claude Opus 5.5 répondant en anglais au lieu du coréen à la fin de tâches longues ; les réponses finales de Lead et des bots s’affichent désormais en coréen.
- Correction des fichiers de configuration et de compte corrompus après un arrêt forcé entraînant la perte des connexions et réglages ; ils sont désormais restaurés depuis la dernière copie valide (#151).
- Correction de la création ou modification de fichiers dans des dossiers synchronisés tels que NAVER MYBOX échouant avec EPERM (#138).
- Correction de la liste des modèles restant vide après connexion à OpenCode Go (#141).
- Correction d’une installation interrompue du moteur code-tidy restant bloquée sans réinstallation ; l’échec est désormais signalé et réinstallé par moteur (#152).
- Correction de l’enregistrement d’un fournisseur personnalisé avec une liste de modèles lente échouant par dépassement de délai.
- Correction du lancement d’une nouvelle tâche renvoyant à un écran blanc.
- Correction de la liste des sous-agents terminés disparaissant après le redémarrage de l’application ou du service d’arrière-plan.
- Correction des sous-agents dans des tâches déléguées par le bot principal rapportant une réponse intermédiaire comme résultat avant la fin.
- Correction des tâches en attente d’approbation apparaissant comme bloquées ou interrompues par un délai d’attente.
- Correction des sous-agents calquant les réglages de contexte, d’effort de raisonnement et de vitesse du chat principal en ignorant le réglage de Maintainer.
- Correction d’une réponse longue arrivant d’un coup qui paraissait blanche et estompée un court instant.
- Correction d’une saisie en file d’attente arrêtée qui s’exécutait à nouveau après récupération (#142, merci à @22nsuk).
- Correction des tâches shell dont la fin n’avait pas été confirmée et qui étaient considérées comme terminées (#133, merci à @22nsuk).
- Correction des tâches en cours perdant leur protection lorsque le registre de l’espace de travail était corrompu (#117, merci à @22nsuk).
- Correction des modèles Cursor perdant les identifiants d’appel d’outil et des transferts d’outils bloqués ne se terminant jamais (#156, merci à @22nsuk).
- Correction de l’indicateur de saisie ne disparaissant jamais dans les salons de bots et des messages envoyés en cours de réponse perdus.
- Correction de l’avis « results omitted » n’apparaissant pas dans le chat d’un bot lorsque de nombreux résultats de routine s’accumulaient.
- Correction du compteur de non-lus de la liste des bots prenant aussi en compte les appels d’outils.
- Correction des notifications de fin d’autres sessions n’apparaissant pas lorsque l’application était visible à l’écran.
- Correction de la liste des sessions sautant sur téléphone lors du défilement lorsque son ordre changeait, et des volets de réglages sur iPhone ne se fermant pas au toucher à l’extérieur.
- Correction des liens d’adresses e-mail dans les réponses qui ne réagissaient pas au clic.
- Correction des hooks PreToolUse ignorés lors de la réouverture ultérieure de sessions, comme lors du tour de suivi d’un agent (#161).
- Correction de la connexion GitHub bloquée sur « Démarrage de la connexion à GitHub… » (#162).
- Correction de l’effort de raisonnement qui continuait d’afficher Auto après en avoir choisi un autre (#131).
- Correction du bouton plein écran des vidéos dans le panneau latéral qui ne faisait rien (#160, merci à @Deno2026).
- Correction de l’application affichant « Object has been destroyed » lors de la fermeture de sa fenêtre avec la superposition du bot principal activée.
- Correction d’une commande Git lente qui provoquait la reconnexion de l’application à son service d’arrière-plan et la perte temporaire des mises à jour de session en direct.

## v1.3.1 - 2026-10-20

Un correctif de stabilisation pour les problèmes rencontrés depuis la 1.3.0, avec un juge d'effort de raisonnement amélioré.

Nous sommes désolés que la mise à jour 1.3.0 ait réinitialisé certaines données de workflow pour certains utilisateurs.

### Modifications

- Modification des messages envoyés pendant une tâche en cours pour qu'ils apparaissent immédiatement dans la discussion, avec **Envoyer maintenant** jusqu'à ce qu'ils soient lus ; la file d'attente au-dessus de la zone de saisie disparaît.
- Modification des cartes d'approbation pour actions sortantes pour qu'elles n'apparaissent que lorsqu'un bot envoie, publie ou supprime ; les sessions de codage ne demandent plus de confirmation.
- Modification du bot représentatif et de Lead pour conserver des modèles distincts, et faire en sorte que l'envoi sans modèle ouvre le sélecteur de modèles au lieu d'en choisir un automatiquement.
- Modification des bots et des agents pour transmettre les pièces jointes et les fichiers générés lorsqu'ils se passent du travail.
- Modification des cartes visualize à raison d'une carte par tâche, regroupant les pages ouvertes sous forme de miniatures.
- Modification des boîtes de dialogue de confirmation comme la suppression, passant du style par défaut de Windows à des boîtes adaptées au thème de l'application.
- Suppression du sélecteur de modèles et de l'indicateur de contexte de la zone de saisie des salons de bots.
- Modification de GitHub qui n'est plus un connecteur ; il utilise directement la CLI GitHub connectée.
- Ajustement des notifications d'erreur afin d'afficher une erreur explicite au lieu du message brut lorsqu'un modèle est indisponible ou qu'une clé est invalide.
- Ajustement des styles de sortie afin que les réponses adoptent des paragraphes, des tableaux ou des listes selon le contenu.
- Modification du calcul des tok/s de la zone de saisie pour prendre en compte l'attente du premier jeton, conformément à la fenêtre Utilisation.
- Modification de l'effort de raisonnement automatique pour utiliser l'évaluateur de raisonnement automatique v7, en accord plus fréquent avec les évaluations de référence que la version v6.

### Corrections de bugs

- Correction de l'enregistrement des options de modèle de Lead qui échouait avec « model selection contains an unsupported field » (#132).
- Correction des discussions de bots qui échouaient avec « provider message prefix changed outside compaction ».
- Correction du modèle Lead vide après la mise à jour vers 1.3.0 ; il reprend désormais le dernier modèle utilisé dans une nouvelle tâche, et les bots conservent le modèle avec lequel ils ont discuté.
- Correction des anciens agents personnalisés qui s'affichaient comme des bots après la mise à jour vers 1.3.0.
- Correction de la personnalité du bot représentatif qui s'immisçait dans les sessions de codage.
- Correction du bot représentatif qui ne transmettait pas son rapport après avoir délégué du travail à une autre session ; les rapports reprennent désormais après un redémarrage.
- Correction des sessions de tâche d'agent créées par le bot représentatif qui s'ouvraient avec un modèle vide (« Sélectionner un modèle »).
- Correction du passage à la page Bots qui remplaçait la zone principale par la discussion du bot représentatif.
- Correction de la zone de saisie qui n'acceptait plus de saisie après la suppression d'un salon de bots.
- Correction des agents qui ne passaient pas à leur modèle suivant lorsque le premier atteignait sa limite d'utilisation.
- Correction du chargement infini sur téléphone lorsque le PC connecté était éteint ; il indique désormais qu'il ne peut pas se connecter et permet de réessayer (#134).
- Correction du défilement sur téléphone qui s'arrêtait ou sautait lors du chargement des messages précédents.
- Correction de l'ouverture lente du panneau visualize sur le téléphone.
- Correction de Gemini 4 Argon qui échouait avec 404 lors d'une connexion avec Antigravity.

## v1.3.0 - 2026-10-20

Ajout d'un système de bots, prise en charge de nouveaux connecteurs, dont Gmail par mot de passe d'application, et meilleure stabilité du client.

### Nouvelles fonctionnalités

- **Discussions avec des bots** — Ajout de discussions avec des bots façon messagerie avec fils persistants dédiés, profils de bots personnalisables et le bot représentatif par défaut Mixy.
- **Salons de groupe** — Ajout de salons de groupe où plusieurs bots collaborent, avec mentions `@`, pièces jointes transmises aux bots ciblés et coordination légère par un superviseur utilisant le modèle Maintainer.
- **Cartes d'approbation pour actions sortantes** — Ajout de cartes d'approbation pour l'envoi de messages, d'e-mails, de publications, de paiements et de suppressions, affichant les détails exacts avant toute exécution.
- **Routines dans les discussions de bots** — Ajout de l'exécution des planifications et des webhooks sous forme de tours dans la discussion de leur bot propriétaire.
- **Guide de configuration** — Ajout d'un guide de première configuration avec recommandations de modèles rôle par rôle et détection du forfait d'abonnement.
- **Connecteurs** — Ajout de connecteurs vers des services externes, dont Gmail par mot de passe d'application, pour que les bots travaillent avec vos comptes.

### Modifications

- Modification de la zone de saisie sur PC en une barre sur une seule ligne qui s'agrandit avec les prompts plus longs.
- Modification des longues listes de sessions et des transcriptions volumineuses pour un défilement plus fluide.
- Modification des vues de diff de session pour replier les lignes inchangées et supprimer les bannières de fichiers manquants.
- Modification des mises à jour de l'application mobile pour se télécharger en arrière-plan, avec affichage de l'état dans Réglages et la barre d'activité.
- Ajustement du panneau latéral visualize pour s'élargir sur la même plage que le volet du navigateur.
- Modification des routines pour abandonner leurs champs propres de modèle et de workflow et utiliser la configuration du bot propriétaire.

### Corrections de bugs

- Correction du défilement de transcription sur téléphone qui se bloquait lorsqu'un mot diffusé finissait son fondu pendant un glissement.
- Correction des messages en file d'attente et de leurs pièces jointes perdus ou ignorés après un redémarrage (#119, merci à @22nsuk).
- Correction des paramètres restaurés depuis une sauvegarde plus ancienne lorsque deux enregistrements tombaient au même instant (#120, merci à @22nsuk).
- Correction des commandes shell terminées alors que des processus enfants tournaient encore après un échec de démarrage ou une annulation (#124, merci à @22nsuk).
- Correction de la recherche qui listait deux fois le même fichier sous des écritures de chemin différentes (#118, merci à @22nsuk).
- Correction du saut de la liste des sessions lors de l’ajout ou du retrait des favoris ou de la suppression d’une session (#129, merci à @oh1701).

### Divers

- Mise à jour des traductions de l'interface dans toutes les langues prises en charge.

## v1.2.6 - 2026-10-18

L'application de bureau consomme désormais moins de ressources en veille et change de session plus rapidement, les commandes shell passent en arrière-plan après 60 secondes, et la gestion des modèles ainsi que la connexion à OpenCode Go font leur apparition.

### Nouvelles fonctionnalités

- **Gestion des modèles** — Ajout d'une page dans Réglages pour ajouter des modèles aux favoris et les masquer, ainsi qu'un menu contextuel dans le sélecteur de modèles.
- **Connexion à OpenCode Go** — Ajout de la connexion à OpenCode Go avec votre compte OpenCode ; elle remplace l'ancienne clé API.

### Modifications

- Modification de l'application de bureau pour consommer moins de CPU en veille et changer de session plus rapidement.
- Modification du shell pour faire passer une commande en arrière-plan après 60 secondes ; les notifications de fin incluent désormais le code de sortie et la sortie.
- Modification des listes de fournisseurs pour afficher la raison de l'échec de chargement des modèles au lieu d'une liste vide, et ajout d'un lien vers la clé API pour les fournisseurs connectés.
- Modification de l'archivage ou de la suppression d'une session occupée pour demander d'abord une confirmation (#109).
- Modification des réponses pour une lecture plus concise et un regroupement des résultats, causes et décisions ; les tableaux s'ajustent désormais à la ligne au lieu de défiler horizontalement.

### Corrections de bugs

- Correction du blocage du backend sous une lourde charge d'agents suivi de son redémarrage automatique, ce qui interrompait les agents en cours d'exécution.
- Correction de l'annulation qui laissait les processus enfants et les serveurs en cours d'exécution (#115).
- Correction des textes collés difficiles à lire ou à modifier lorsqu'ils étaient longs (#110), et de la saisie d'un simple `/` dans la zone de saisie (merci à @oh1701).
- Correction de la boîte de dialogue de confirmation du shell qui repoussait ses boutons hors de l'écran (#114) et des dossiers `.git` vides qui bloquaient les tâches (#108).
- Correction des totaux d'utilisation des agents qui omettaient les agents fermés (#99, merci à @22nsuk).
- Correction des pièces jointes perdues pendant le chargement, et d'un agent en échec marquant tout l'onglet de sa session comme ayant échoué.
- Correction de chaque tour échouant avec « Workspace activity cannot be verified » après qu'un plantage a endommagé le registre de l'espace de travail.
- Correction des délais d'attente de compte expirés qui n'étaient pas réessayés (#106), des sauvegardes de paramètres perdant les originaux (#105) et de l'historique d'utilisation illisible bloquant les totaux (#103), merci à @22nsuk.

## v1.2.5 - 2026-10-18

Les téléphones se connectent désormais plus rapidement et sans fenêtres contextuelles, l'application de bureau ne ralentit plus après l'exécution de nombreux agents, et les réponses en streaming s'affichent de manière plus fluide.

### Modifications

- Modification des connexions de téléphone pour se reconnecter automatiquement sans pop-up ni compte à rebours ; un petit point n'apparaît que lors d'une interruption prolongée.
- Modification des réponses en streaming pour s'afficher mot par mot avec un fondu doux, sans sauts dus au Markdown incomplet ; les blocs de code apparaissent avec leur contenu.
- Modification de l'état de l'agent pour afficher Done jusqu'à l'ouverture du résultat, puis Idle.
- Modification du menu de branche pour s'ouvrir depuis un bouton `…` ou par un clic droit ; sur les téléphones, appuyez longuement sur une branche.
- Modification des pages visualize sur les téléphones pour s'ouvrir directement sans invite Run, comme sur le bureau.
- Ajustement du panneau d'utilisation et du résumé de l'îlot de la zone de saisie pour conserver leur hauteur pendant le chargement des chiffres.
- Modification du code QR d'installation Android pour télécharger directement l'application.

### Corrections de bugs

- Correction des messages envoyés et des réponses qui n'apparaissaient pas dans la conversation après le redémarrage de l'application tant qu'elle n'était pas rouverte (#113, merci à @oh1701).
- Correction de l'application de bureau marquant des pauses d'environ une seconde dès qu'il existait plus de 256 sessions d'agents.
- Correction des requêtes des téléphones bloquées derrière des lectures lentes de Git et d'utilisation sur le bureau.
- Correction des téléphones déconnectés lorsque le bureau était occupé, et de la première connexion après ouverture de l'application prenant plus de 10 secondes.
- Correction des téléphones restant indéfiniment sur « Allowed. Connecting… » ou affichant « Request expired » après approbation par le PC.
- Correction d'un téléphone demandant à nouveau une approbation au lancement après la perte de sa connexion enregistrée.
- Correction des téléphones apparaissant connectés pendant le redémarrage du PC, chaque message arrivant à expiration.
- Correction de la déconnexion définitive des téléphones associés lorsque le PC ne parvenait pas à lire son identité de connexion.
- Correction d'une vérification lente de chemin de fichier qui bloquait toutes les autres requêtes du téléphone.
- Correction du défilement vers le haut dans les longues conversations qui bloquait pendant le chargement des messages plus anciens (#104).
- Correction de la conversation ramenée vers le bas lors du défilement vers le haut sur téléphone pendant une réponse en cours.
- Correction du chevauchement d'icônes sur les cartes de fichiers et des notifications répétées d'échec de téléchargement.

## v1.2.4 - 2026-10-17

Mise à jour comprenant le contrôle des sessions d'agents et l'attribution de modèles de secours, la préparation automatique des worktrees, l'optimisation des sorties du harness et des améliorations générales des performances.

### 1. Améliorations du harness : réduction de la sortie, styles plus clairs et stabilisation générale

- Les rapports de fin d'agent et les cartes de questions ont été simplifiés, et les sorties des outils Git, recherche et GitHub ont été réduites pour économiser des jetons.
- Le nettoyage des processus shell en arrière-plan et des outils externes a été stabilisé, et la détection d'agents ne répondant pas lors de longues tâches a été améliorée.

### 2. Améliorations des outils de génération de médias

- La stabilité de la génération d'images ChatGPT a été améliorée, la prise en charge des arrière-plans transparents a été ajoutée et les modèles préférés peuvent être épinglés par type de média.

### 3. Attribution de modèles de secours pour les agents

- Ajout de modèles de secours qui s'activent dans l'ordre en cas d'échec du modèle principal, et possibilité de spécifier directement un modèle lors du lancement de sous-agents (#86).

### 4. Améliorations des worktrees

- Ajout de l'installation automatique des paquets et de la configuration de l'environnement lors de la création d'un worktree, et amélioration de la réactivité du menu des branches.

### 5. Stabilisation des appels d'outils par fournisseur

- Correction des erreurs de traitement de la réflexion de Claude sur Antigravity, ajout du suivi d'utilisation et renforcement de la fiabilité du raisonnement et des appels d'outils sur les passerelles personnalisées (#79, #94, merci à @22nsuk and @sukjong2002).
- Stabilisation de la connexion et des nouvelles tentatives d'Antigravity, et amélioration de l'exécution des outils dans les environnements compatibles Cursor et OpenAI.
- Possibilité de vérifier directement l'état des fournisseurs enregistrés sur le PC depuis les fenêtres SSH distantes (#77, merci à @22nsuk).
- Amélioration de la compression des requêtes Anthropic et ChatGPT avec repli sécurisé pour accélérer le début des réponses.

### 6. Renouvellement de la gestion des sessions d'agents

- Les agents terminés restent désormais dans le panneau pendant 1 heure, et le résumé du nombre de tâches par statut ainsi que les avis d'attente ont été rétablis.

### 7. Gestion des sessions par l'agent Lead

- Possibilité pour l'agent Lead de consulter la liste et le contenu des autres sessions et de les gérer directement en envoyant des messages, en annulant ou en supprimant des sessions.

### 8. Optimisations des performances distantes et de bureau

- Les reconnexions distantes ne récupèrent rapidement que le contenu manqué, et la fluidité de la diffusion ainsi que la vitesse de changement de session sur mobile ont été améliorées.
- Réouverture directe des 2 sessions les plus récentes sur mobile et correction du blocage sur l'écran de démarrage.
- Optimisation des panneaux de bureau, de la barre latérale, du changement de session, de l'éditeur et des paramètres pour une ouverture plus rapide et des transitions plus fluides.

### 9. Améliorations du téléchargement depuis l'application distante

- Ajout du téléchargement en ZIP de dossiers excluant les fichiers inutiles dans l'application web distante et élargissement des types de fichiers téléchargeables via des liens de conversation.
- Amélioration de l'enregistrement de fichiers sur mobile et de l'activation des notifications (l'enregistrement de fichiers sur Android/iOS s'applique après mise à jour de l'application).

### 10. Autres corrections de bugs et améliorations mineures

- Suppression des limites d'appels et de débit sur les connexions de modèles distants SSH (#101).
- Reprise automatique des objectifs suspendus dès que l'utilisation est réinitialisée et correction de plusieurs bugs dans le panneau des modifications et l'affichage de l'état des commandes.
- Correction du blocage du navigateur interne lors de la connexion Google et des contrôles antibots (#102).

## v1.2.3 - 2026-10-16

Depuis le lancement, vous êtes bien plus nombreux que prévu à utiliser Mixdog, et nous vous en sommes sincèrement reconnaissants. Certaines parties sont encore instables et nous les corrigeons aussi vite que possible. Vos signalements et pull requests ont façonné une grande partie de cette version. En cas de problème, faites-le-nous savoir depuis **Réglages → À propos → Commentaires**.

Nouveau dans le raisonnement automatique ? Un petit modèle d'évaluation sur votre PC choisit l'intensité de réflexion du modèle pour chaque message et étape. Découvrez son fonctionnement et ses performances sur Terminal-Bench 2.1 dans [Effort de raisonnement automatique](https://github.com/tribgames/mixdog/blob/main/docs/auto-reasoning-effort.md).

Ajout du déplacement d'un chat vers un worktree depuis l'îlot de la zone de saisie, d'un streaming de texte plus fluide et d'un service en arrière-plan plus rapide et plus fiable.

### Nouvelles fonctionnalités

- **Worktrees depuis l'îlot** — Ajout d'un segment de branche à l'îlot de la zone de saisie qui déplace un chat vers un worktree, en emportant ou en laissant les modifications non validées.
- **Cartes de questions** — Ajout d'une carte pour les questions qu'un agent vous pose, dans l'application de bureau et le TUI.
- **`/btw`** — Ajout de `/btw` pour poser une question rapide sans interrompre la tâche en cours.
- **Outil de session** — Ajout d'un outil permettant à l'agent de renommer, compacter, dupliquer et déplacer la session en cours (#14, merci à @hyeon1035298).
- **Plusieurs PC sur Android** — Ajout du basculement entre un maximum de 16 PC enregistrés dans l'application Android (#83, merci à @yupguni).
- **Récupérer les modifications interrompues** — Ajout d'un panneau de récupération qui affiche les modifications de fichiers interrompues par un plantage et les restaure ou les ignore en toute sécurité (#60, merci à @22nsuk).

### Modifications

- Modification des réponses en streaming pour qu'elles s'affichent de façon fluide au fil de la saisie plutôt que par vagues d'une ligne.
- Modification de la fermeture, des nouveaux chats et du volet Modifications pour qu'ils répondent beaucoup plus rapidement.
- Modification des schémas d'outils MCP pour les convertir selon chaque fournisseur, afin que les outils fonctionnant dans d'autres applications fonctionnent dans Mixdog ; un outil défaillant est ignoré avec un avertissement.
- Modification des totaux d'utilisation pour qu'ils restent masqués lorsqu'un fournisseur ne signale pas l'utilisation de chaque appel (#90, #91, merci à @22nsuk).
- Modification du déplacement des modifications vers un worktree pour refuser les fichiers ignorés par Git dans status, afin de ne perdre aucune modification.
- Modification des sauvegardes des réglages pour qu'elles restent associées à chaque profil, afin que les réglages d'un profil ne soient jamais écrasés par un autre.
- Remplacement du bandeau de versions de Visualize par un menu Versions, et ajout du renommage des onglets par double-clic ainsi que de la coloration des commandes barre oblique.
- Remplacement des icônes de fournisseurs par les logos officiels.
- Modification du raisonnement automatique pour s'exécuter également sur les routes de connexion ChatGPT.

### Corrections de bugs

- Correction de l'échec HTTP 400 des modèles Claude sur Antigravity en raison des schémas d'outils (#80, merci à @ProofPage).
- Correction du bouton Nouvelle branche dans le chat qui ne faisait rien (#85, merci à @oh1701).
- Correction des agents nouvellement démarrés qui ne voyaient pas les outils MCP lors de leur premier tour (#88, merci à @oh1701).
- Correction du blocage du service en arrière-plan lors de la suppression de sessions, et du retour des sessions supprimées ou de leurs onglets.
- Correction de la base de données restant parfois ouverte après avoir quitté l'application.
- Correction du premier message après avoir changé le modèle d'un chat qui échouait avec « Session state changed unexpectedly ».
- Correction du bouton retour d'Android qui ne fermait pas le panneau latéral droit.
- Correction du nom de branche de l'îlot apparaissant en retard et décalant la mise en page, et du scintillement des lignes shell à la fin d'une commande.
- Correction du panneau latéral restant ouvert après la fermeture de son dernier onglet, et du panneau Visualize restant réduit lorsqu'un visuel s'ouvrait.
- Correction des commutateurs de fournisseurs développeurs apparaissant désactivés après activation, et des erreurs de fournisseurs personnalisés affichant des messages internes.
- Correction des sauts de transcription lors de la modification de la hauteur de la zone de saisie.

### Divers

- Correction d'une erreur de compilation du bureau (#89, merci à @22nsuk).

## v1.2.2 - 2026-10-14

Ajout de la connexion OAuth MCP explicite, du changement de modèle sur place et d'une bannière de quota sur une seule ligne.

### Nouvelles fonctionnalités

- **Connexion MCP** — Ajout d'une connexion OAuth explicite pour les serveurs MCP avec état, boîte de dialogue partagée, collage à distance et commandes TUI (#74, merci à @oh1701).
- **Changer de modèle sur place** — Ajout du changement de modèle d'un chat sans ouvrir de nouvelle session, et de l'option Bifurquer dans le menu de session (#73, #52, merci à @grapefruit0205).
- **Bannière de quota** — Ajout d'une bannière d'une ligne au-dessus de la zone de saisie lorsqu'une limite est atteinte ; Reprendre réserve la prochaine exécution pour l'heure de réinitialisation.
- **Menu fichiers** — Ajout d'un compteur de fichiers sur l'îlot suivant les modifications de session non validées, avec Voir les modifications et Supprimer l'historique.
- **Taille du texte du chat** — Ajout d'un réglage de taille de police du chat par appareil.

### Modifications

- Modification des nouvelles tentatives des fournisseurs pour respecter les limites et délais propres à chacun, en affichant l'attente restante avec possibilité d'annuler.
- Modification des messages d'erreur pour indiquer la cause et l'étape suivante, et masquer Réessayer lorsqu'une nouvelle tentative ne peut pas aider.
- Modification des commandes shell pour rester au premier plan pendant 10 secondes par défaut, jusqu'à 30 secondes, avant de passer en arrière-plan.
- Ajustement de l'application de bureau, du raisonnement automatique et du service en arrière-plan pour réduire les requêtes périodiques, le rendu et la mémoire lors des longues sessions.

### Corrections de bugs

- Correction du gel d'une à deux secondes du service en arrière-plan toutes les 30 minutes.
- Correction de la perte des notifications de fin des agents lors de l'annulation d'un tour ayant déjà produit une sortie.
- Correction de l'îlot de la zone de saisie affichant les agents en cours d'exécution comme inactifs ou terminés.
- Correction du blocage lors du changement de session pendant l'attente de l'analyse des modifications d'autres sessions.
- Correction des boîtes de dialogue du navigateur sortant du volet, de l'impossibilité de finaliser la confirmation de départ et de l'échec des raccourcis de copie du navigateur.
- Correction de l'échec de mise en cache des invites chez les fournisseurs personnalisés Responses et des projets de session hérités ne correspondant pas à la barre latérale (#70, #75, merci à @sukjong2002).
- Correction du scintillement des tableaux en streaming, des sauts de la transcription pendant l'exécution d'un tour et de la persistance de la carte de quota après un changement de fournisseur.

### Divers

- Suppression des helpers non utilisés (#67, merci à @22nsuk).

## v1.2.1 - 2026-10-14

Ajout de l'importation de conversations depuis Codex et Claude Code, du fournisseur Command Code et des mentions de compétences avec `$`, et correction de l'observation des entrées de Computer Use, des scripts de compétences, du raisonnement automatique et de plusieurs problèmes de session.

### Nouvelles fonctionnalités

- **Importer des conversations** — Ajout de Réglages > Général > Importer des conversations pour importer les discussions Codex et Claude Code de ce PC dans Mixdog.
- **Command Code** — Ajout de Command Code comme fournisseur permettant de se connecter avec votre compte Command Code.
- **Règles de changement de compte** — Ajout des options Manuel, Changer à la limite et Plus de marge d’abord pour les fournisseurs ayant plusieurs comptes.
- **Mentions de compétences avec `$`** — Ajout de `$` dans la zone de saisie et le TUI pour sélectionner une compétence et l'appliquer au message.
- **Barre d'utilisation de 5 heures** — Ajout d'une option du menu d'utilisation affichant une barre de 5 heures à côté de la période la plus longue sur le rail latéral (#66).
- **Cartes de retour de visualisation** — Ajout de cartes dans la zone de saisie pour les épingles, sélections et ajustements en file, ainsi que des épingles sur images, vidéos et zones.
- **Fermer Goal** — Ajout d'un bouton pour fermer un Goal terminé.

### Modifications

- Modification des serveurs MCP des plugins Claude Code et Codex pour se connecter automatiquement sans activation manuelle, et ajout du chargement des compétences de plugins (#58).
- Modification de la liste des sessions pour se charger depuis une base de données locale et des caches afin de s'ouvrir plus rapidement.
- Modification des compétences sur serveurs SSH pour router les appels de modèles via votre PC, évitant d'enregistrer des identifiants sur le serveur.
- Modification des mentions de fichiers avec `@` pour afficher les dossiers en premier.
- Modification des icônes de Muse Code et MiMo pour afficher leurs propres icônes.
- Modification des miniatures d'images envoyées pour se charger sous forme d'aperçus réduits sur le PC et les téléphones jumelés.
- Ajustement du chargement des outils MCP, des recherches de fichiers et des sauvegardes de compte pour ne plus bloquer le service d'arrière-plan dans les longues sessions.
- Ajustement de l'indicateur de progression de Goal pour toujours afficher cinq cellules.
- Ajustement de l'îlot de la zone de saisie pour se positionner 12px au-dessus de la carte de prompt et rétablissement des lignes d'activité des outils à 14px.

### Corrections de bugs

- Correction de Computer Use restant indisponible avec « foreground input observation is unavailable » ; les entrées manquées comptent comme utilisateur, l'observation récupère seule et le diagnostic indique la cause (#66).
- Correction de l'ajout d'un serveur SSH dans l'application installée qui restait bloqué sur « Connexion… » en intégrant le fichier lock du serveur (#69, merci à @victorwon2001).
- Correction des liens du chat qui ouvraient le navigateur intégré sur une page `about:blank` vierge au lieu du lien (#63).
- Correction des scripts de compétences intégrés, dont le validateur, qui échouaient sur certaines installations et shells (#62).
- Correction des nouvelles tâches mémorisant un flux supprimé afin qu'elles démarrent sur Default (#64).
- Correction du raisonnement automatique ne s'appliquant pas sur les routes Claude en 1.2.0, et d'une évaluation lente provoquant le dépassement de délai des suivantes.
- Correction des fournisseurs Gemini, Anthropic, OpenAI et compatibles OpenAI ne listant pas les modèles lorsque la clé était ajoutée après le démarrage.
- Correction d'un second message envoyé juste après le début d'une nouvelle tâche ouvrant une session distincte.
- Correction du défilement rapide vers le haut sur téléphone qui se bloquait puis sautait loin au toucher suivant.
- Correction de l'éditeur de renommage se fermant immédiatement pour les sessions listées à la fois dans un dossier de projet et dans Récents.
- Correction des miniatures affichant la mauvaise image dans les conversations restaurées comportant plusieurs images.
- Correction des commandes de hook héritant des réglages de runtime internes de Mixdog.
- Correction des exécutions headless, comme les appels de modèles depuis des scripts de compétences, incapables d'utiliser Muse Code ou MiMo.
- Correction de la boîte de dialogue de confirmation qui n'apparaissait pas lors de la suppression d'un serveur MCP ou plugin.
- Correction du runtime ONNX qui échouait à se charger sur les PC Windows sans le runtime Visual C++ en intégrant ce dernier à l'application.

### Divers

- Révision des traductions dans l'ensemble des 11 langues.
- Suppression des helpers inutilisés et formatage des tests de bureau (#68, merci à @22nsuk).

## v1.2.0 - 2026-10-13

Cette version introduit le panneau des modifications et les cartes de changements par tour avec commandes d'annulation et de réapplication par tour, conserve l'historique antérieur lisible après compactage et ajoute un outil de visualisation intégré pour les maquettes interactives et diagrammes. Les flux à distance s'étendent avec les connexions de serveur SSH, les sessions worktree Git isolées, le contrôle des shells en arrière-plan et le téléchargement direct de fichiers sur les téléphones associés. L'interface propose également un contraste accru, un défilement mobile plus fluide et une organisation flexible des sessions.

### Nouvelles fonctionnalités

- Après le compactage d'une conversation, les messages précédents, cartes d'outils et diffs restent lisibles au-dessus d'un séparateur « Conversation compactée » au lieu de disparaître. Ils sont conservés pour affichage uniquement (jamais envoyés au modèle), se rechargent en faisant défiler vers le haut après un redémarrage, occupent jusqu'à environ 32 Mo par session (les plus anciens étant nettoyés en premier), filtrent les valeurs sensibles et sont supprimés avec la session ; les sessions poursuivies lient l'historique au lieu de le dupliquer. Annuler, réappliquer et réessayer ne sont pas proposés pour les tours antérieurs au compactage.
- Le nouveau panneau des modifications offre une vue défilante unique de tous les diffs de fichiers modifiés avec des onglets latéraux : l'onglet « Modifications » affiche tous les fichiers, tandis qu'un clic sur un fichier dans une carte de tour ouvre uniquement son onglet. Il fonctionne sans Git grâce aux enregistrements de changements de la session, colore la syntaxe, renvoie les lignes longues à la ligne sans défilement horizontal, replie ou déplie les fichiers au clic sur une ligne, ouvre un fichier dans un onglet avec `↗`, annule les modifications avec `↶` et liste les fichiers hors projet en lecture seule avec chemin complet dans l'infobulle. Fermer le dernier onglet ferme le panneau.
- Une carte de modifications sous chaque tour indique le nombre de fichiers modifiés, un résumé de diff de +N −N lignes, un bouton pour afficher les modifications et la liste des fichiers modifiés.
- Les cartes d'outils repensées affichent le changement apporté par chaque édition individuelle plutôt que le cumul du tour, dans la même vue de diff que le panneau des modifications, et indiquent les ajouts et suppressions de lignes pendant l'exécution.
- Un outil de visualisation intégré génère des maquettes de projet et diagrammes intégrés (Mermaid, SVG, ECharts, HTML et Markdown) dans des onglets dédiés du panneau latéral. Vous pouvez inspecter les éléments, capturer les erreurs de page, laisser des retours épinglés avec sélection de données pour le prochain message, comparer et restaurer les versions et exporter les créations en PNG ou PDF.
- Les sessions worktree Git permettent de travailler sur des branches isolées sans toucher au dossier de travail actuel. Un sélecteur de branche au-dessus de la zone de saisie permet de choisir ou créer une branche worktree au lancement d'une tâche, avec fusions sécurisées évitant tout résidu de conflit.
- Connectez-vous à des serveurs distants en SSH depuis Réglages > Connexion. Mixdog s'installe automatiquement sur le serveur, s'ouvre dans sa propre fenêtre avec un panneau Ports avec redirection de ports, navigation dans les fichiers distants et terminaux, et relaie les appels de modèles via votre PC afin de ne stocker aucun identifiant sur le serveur.
- Les téléphones associés peuvent désormais télécharger et partager des fichiers générés par l'assistant et des médias directement depuis les liens du chat, avec progression du transfert, reprises et annulation (enregistré dans Téléchargements sous Android et via la feuille de partage sous iOS ; avec la prochaine mise à jour de l'application Android ou version iOS) (#40). L'accès des téléphones associés est strictement limité aux projets enregistrés et aux fichiers créés dans la session.
- Les commandes shell en arrière-plan peuvent être interrompues directement depuis l'application ou à distance. Les commandes terminées restent listées jusqu'à leur fermeture au lieu de disparaître aussitôt, et le panneau des tâches s'ouvre pour afficher les commandes en cours aux côtés des agents avec cumul des jetons consommés et appels d'outils.
- Déplacez une session vers un autre projet depuis le menu latéral ou par glisser-déposer sans déplacer son dossier sur le disque ; les sessions situées dans les sous-dossiers et worktrees d'un projet sont regroupées automatiquement sous ce projet.
- Les panneaux latéraux sur mobile (navigateur, terminal, modifications et aperçu) adoptent le même en-tête que sur PC : onglets, menu de basculement de panneau et bouton de fermeture. Dans le navigateur du téléphone, `+` ouvre un nouvel onglet dans le panneau latéral de la session, et les onglets s'alternent et se ferment comme sur PC (nécessite l'application PC mise à jour).
- Les images envoyées dans le chat conservent leurs miniatures après redémarrage, et les cartes de fichiers HTML et de visualisation affichent un aperçu réel de la page rendu localement dans un bac à sable isolé sans accès réseau pour les fichiers du projet.
- La zone de saisie liste les agents en cours d'exécution dans le même format que la fenêtre des agents, et masque automatiquement la section shell lorsqu'aucun shell d'arrière-plan n'est actif.
- Fermer le dernier onglet de terminal, navigateur ou fichier ferme automatiquement le panneau latéral, et rouvrir le terminal lance un onglet vierge (basé sur #49 par @moveju112).
- Les dossiers de projets et sections de la barre latérale restent ouverts par défaut et mémorisent leur état replié, tandis que sélectionner une session dans un dossier replié l'ouvre automatiquement. Les sessions peuvent aussi être réorganisées par glisser-déposer ou triées par activité récente.
- L'application Android peut désormais vérifier les mises à jour en arrière-plan, télécharger, vérifier les signatures et installer directement les nouvelles versions (avec la prochaine mise à jour de l'application Android).
- Le raisonnement automatique peut désormais être configuré individuellement par route de modèle dans les réglages de route et désactivé pour les automatisations avec `+noauto`. Dans Réglages > Connexion, vous pouvez également attribuer des pseudonymes locaux personnalisés aux appareils distants associés.

### Modifications

- Couleurs d'accentuation plus nettes et contraste de texte renforcé ; les en-têtes de cartes d'outils et de tours adoptent un gris subtil avec des cadres en contour ; le code en ligne s'affiche sous forme de pastilles grises et les citations avec un filet gauche ; le texte sélectionné et les numéros de ligne des diffs atteignent un contraste de 4.5:1 dans les deux thèmes.
- Le volet latéral s'ouvre sans ombre portée et assombrit l'arrière-plan de 40%.
- Le sélecteur de branche et de worktree au-dessus de la zone de saisie n'apparaît que dans les projets Git et uniquement avant le début de la conversation.
- Le décompte des fichiers modifiés dans la zone de saisie couvre désormais l'ensemble de la session au lieu d'être réinitialisé à chaque tour.
- Le bouton de visualisation a été retiré de l'en-tête du panneau ; les visualisations s'ouvrent automatiquement ou depuis leur carte dans la conversation.
- L'anneau de contexte s'ouvre uniquement au clic et non plus au survol (#48).
- Sur mobile, la touche Entrée insère un saut de ligne ; l'envoi s'effectue via le bouton dédié.
- Les messages s'estompent progressivement sous la barre de saisie au lieu d'être coupés net.
- Les fichiers hors projet affichent leur nom avec le chemin complet dans l'infobulle au lieu d'un badge.
- Défilement plus fluide, en particulier sous Android : la conversation se redessine au maximum une fois par image, le voyant de chargement s'anime sur le GPU, la position de défilement est mémorisée à l'arrêt, les gestes tactiles ne sont plus bloqués et l'estompement ne redessine plus toute la liste.
- Les appels d'outils MCP appliquent des délais d'expiration stricts (120 secondes par défaut) sans blocage ni répétition de requêtes annulées, signalent les plantages de processus stdio avec détails et prennent en charge la pagination pour les longues listes d'outils.
- Nettoyage automatique des sessions inactives s'exécute avant que les fins de tâches en arrière-plan ne réveillent la conversation.
- Sous macOS, le lancement de l'application de bureau ajoute les répertoires Homebrew à `PATH` sans supprimer les entrées existantes.
- Le terminal distant mobile intègre une barre de touches dédiée avec touches de modification et de navigation (avec la prochaine mise à jour de l'application Android ou version iOS).

### Corrections de bugs

- Appuyer sur un lien de discussion ouvrait un navigateur intégré vide ; la page se charge désormais correctement et s'ouvre en plein écran sur smartphone (#41).
- L'indicateur de réflexion restait en anglais jusqu'au chargement complet de la langue de l'application ; l'animation de scintillement sur smartphone a été corrigée.
- La carte de tour, la zone de saisie et le panneau des modifications pouvaient afficher des nombres discordants de fichiers modifiés.
- Le premier défilement vers le haut dans les longues conversations pouvait provoquer des sauts d'affichage.
- La fermeture du dernier onglet de terminal recréait un onglet et scintillait (#49).
- La lecture de fichiers ne renvoie plus de contenu obsolète et n'indique plus de plages de lignes non délivrées, même lors de la réécriture sur place d'un fichier volumineux à taille identique (#54, merci à @22nsuk).
- L'enregistrement de fichiers et la restauration par lots préservent l'encodage du texte, refusent les sauvegardes avec perte, protègent les tampons modifiés en cas de conflit et tracent les écritures groupées en conservant permissions et casse des chemins (#39, merci à @22nsuk).
- Sous macOS, `Cmd+Up` et `Cmd+Down` déplacent le curseur dans les champs de texte au lieu de déclencher des raccourcis de navigation de l'espace de travail.
- Les fichiers de configuration et d'état débutant par un indicateur d'ordre des octets (BOM) se chargent sans erreur au lieu d'échouer ou de se réinitialiser.
- La connexion à OpenAI conserve la liste exhaustive des modèles disponibles plutôt que d'en masquer certains par inadvertance.
- Sous Linux, coller ou lire une image provoquait le plantage du service d'arrière-plan de Mixdog et annulait le tour en cours ; les images utilisent désormais une version de la bibliothèque d'images fonctionnelle sur cet environnement (#56, #57, merci à @cronoboris).
- Après une fermeture anormale de Mixdog (arrêt de Windows, programme d'installation, arrêt via le Gestionnaire des tâches), l'application pouvait échouer sur chaque action avec l'erreur « daemon session endpoint is unavailable » et ne plus afficher de discussions jusqu'à la suppression d'un fichier de verrou résiduel ; le verrou obsolète est désormais détecté et l'application récupère d'elle-même. Un fichier illisible dans le dossier temporaire n'empêche plus non plus le service d'arrière-plan de démarrer, et s'il ne peut toujours pas démarrer, les détails de l'erreur affichent la cause réelle ainsi que l'emplacement des journaux.

### Divers

- Révision des traductions des chaînes nouvelles et modifiées dans les 11 langues prises en charge.
- Publication des données brutes d'évaluation pour DeepSeek V4.1 Flash sur Terminal-Bench sur 89 tâches comparant Mixdog à DSH (#43), et ajout du profil d'évaluation complet de GPT-6.1 Sol.
- Icônes de l'application mobile harmonisées avec le design en titane de la version de bureau (avec la prochaine mise à jour de l'application Android).

## v1.1.2 - 2026-10-12

L'avis « Nouveautés » s'affiche désormais après une mise à jour même si le stockage local de l'application a été perdu, attend la fermeture de l'accueil ou de la visite de démarrage, et ne réapparaît plus après un retour à une version antérieure.

Le guide de démarrage ne réapparaît plus pour les utilisateurs existants après une perte du stockage local ou une mise à jour de l'application.

L'utilisation de Muse Code et de MiMo apparaît désormais sur sa propre ligne dans la barre latérale au lieu d'être affichée comme Grok.

La vitesse Ultrafast est affichée en orange sur les libellés de modèle, y compris les lignes d'agents du panneau latéral.

Dans l'îlot de la zone de saisie, un clic sur le segment des fichiers ouvre la liste des fichiers modifiés dans le panneau latéral droit lorsque plusieurs fichiers ont changé (un fichier modifié unique ouvre toujours son diff). Les segments des agents et des shells ouvrent aussi leurs listes dans le panneau latéral, présentées comme la barre latérale Agents et navigables au clavier.

Les lignes d'outils n'affichent plus de balayage lumineux pendant l'exécution.

Ajouter un serveur MCP depuis la boîte de dialogue d'ajout le crée désormais, et un nom déjà existant est refusé au lieu d'écraser le serveur existant.

Sous Linux, « Autoriser » pour l'accès de saisie de Computer Use vérifie désormais l'accès réel à `/dev/uinput`, le répare si nécessaire et explique quoi faire si cela échoue encore : se déconnecter puis se reconnecter, ajouter votre utilisateur au groupe `input` ou activer le module uinput manquant (#32).

## v1.1.1 - 2026-10-12

Poursuivre une session après avoir changé son modèle (« Poursuivre dans <modèle> ») et relancer un tour en échec (« Réessayer ») n'échouent plus avec « submit options contains an unsupported field. »

Muse Code (Meta) est disponible comme fournisseur par abonnement : connectez-vous avec un code d'appareil dans votre navigateur et consultez directement dans Mixdog votre utilisation glissante et hebdomadaire.

La connexion à MiMo (Xiaomi) est disponible dans Réglages → Options pour les développeurs, aux côtés de Cursor et d'Antigravity (désactivée par défaut).

Le nouveau réglage « Fichiers d'instructions » dans Réglages → Général peut inclure automatiquement dans les nouvelles sessions les règles de AGENTS.md / CLAUDE.md de vos dossiers personnels (~/.codex et ~/.claude) et du dossier du projet. Choisissez AGENTS.md, CLAUDE.md, Tous ou Désactivé. Il est désactivé par défaut ; comme ces fichiers sont considérés comme des instructions de confiance, ne l'activez que pour les dépôts auxquels vous faites confiance.

Daybreak Blue devient un commutateur par route sous « Raisonnement automatique » pour les modèles compatibles, d'après la liste de modèles du fournisseur. Le modèle Blue distinct est retiré, et les routes existantes passent à un modèle compatible avec Blue activé.

- L'évaluateur de raisonnement automatique v6 s'installe automatiquement après la mise à jour. Il s'agit d'EmbeddingGemma 2 affiné uniquement pour juger l'effort de raisonnement, et il évalue aussi bien les requêtes que les étapes d'outil des agents. Sur les mêmes 12,029 éléments de test mis de côté, il est plus précis que Jev 1.13 (niveau exact 78,5 % contre 72,7 % ; écart de deux niveaux ou plus 0,6 % contre 1,4 %) et décide en environ 115 ms sur votre PC. Détails : `docs/auto-reasoning-effort.md`

Le raisonnement automatique s'affiche désormais comme « Auto » partout où un modèle et un effort apparaissent, y compris dans la barre latérale des agents, les workflows, les planifications et les webhooks. La ligne d'état de travail indique l'effort réellement choisi par Auto, traduit dans votre langue (par exemple « Réflexion (medium) »).

L'îlot au-dessus de la zone de saisie a été repensé. Les objectifs affichent une icône d'état, des pastilles de progression par tâche et « En cours » ; les agents, les shells et les fichiers modifiés sont comptés séparément avec leurs propres icônes ; et les agents en attente de votre approbation affichent « En attente d'approbation » et un compteur « Action requise » au lieu de paraître occupés. Un clic sur un agent ouvre sa session, le temps écoulé d'un agent est désormais compté depuis le tour en cours et non depuis sa création, et l'îlot reste brièvement affiché à la fin du travail au lieu de clignoter. Le volet Agents signale aussi les agents en attente d'approbation.

Vos propres messages n'affichent plus « depuis ce PC » ; l'origine de l'appareil n'apparaît que sur les messages envoyés depuis d'autres appareils.

La fenêtre d'utilisation s'ouvre immédiatement avec vos derniers chiffres pendant que les plus récents sont actualisés en arrière-plan.

La mise à jour automatique de macOS fonctionne désormais. Les versions précédentes ne disposaient pas du flux de mise à jour macOS, et les installations sur Mac ne pouvaient donc pas se mettre à jour d'elles-mêmes.

La notification « Nouveautés » affichée après une mise à jour n'est plus perdue si elle ne parvient pas à s'afficher ; elle n'est marquée comme vue qu'une fois réellement affichée.

La page des paramètres de connexion ne saute plus à l'ouverture, et le bouton « Utiliser » de « Crédits de réinitialisation » sur téléphone est plus compact.

Les chemins d'outils comme /C:/… sont désormais acceptés, edit accepte old_str / new_str comme alias, plusieurs chemins joints dans une seule chaîne sont compris (dans le projet) et les messages d'erreur sont plus clairs.

Les commandes shell d'arrière-plan de longue durée, comme les serveurs de développement, ne bloquent plus les nouvelles commandes shell.

Les fichiers temporaires sont nettoyés de façon plus sûre, et les nouvelles tâches ne sont plus signalées comme échouées lorsque seul l'enregistrement du titre automatique échoue.

Mixdog Desktop fonctionne désormais sous Linux en AppImage ou en paquet .deb, pour x86_64 et arm64 (glibc 2.31 ou plus récente ; Ubuntu 20.04, Debian 11 et versions ultérieures), et se met à jour automatiquement. Sous GNOME avec Wayland, Computer Use capture les écrans via l’extension GNOME Shell de Mixdog fournie, affiche son indicateur « en cours d’utilisation » dans le shell sans retirer le focus à la fenêtre contrôlée, et s’arrête avec Ctrl+Alt+Esc ; après la première installation de l’extension, fermez puis rouvrez votre session une fois.

Mixdog pour Android 0.1.12 propose un nouvel appairage : sur votre PC, ouvrez Réglages > Connexion > Téléphone, scannez le code QR pour installer l’application, puis saisissez dans l’application le code à 6 chiffres affiché et autorisez-le sur votre PC. Cette version corrige aussi la zone de message masquée par le clavier sous Android 15.

## v1.1.0 - 2026-10-11

- Une nouvelle option Téléphone dans Réglages > Connexion affiche un code QR pour installer l'application mobile Mixdog (disponible sur iPhone via la bêta TestFlight et sur Android sous forme d'APK). Une fois installée, l'association s'effectue en saisissant un code à 6 chiffres dans l'application et en l'approuvant sur votre PC de bureau.

- L'application web peut désormais recevoir des notifications push de tous les PC associés, vous tenant informé des tâches terminées et des réponses du modèle sur l'ensemble de vos ordinateurs.

- Les fichiers Markdown proposent désormais les modes Aperçu, Enrichi et Source, accompagnés d'un plan et d'un aperçu côte à côte. L'éditeur enrichi réécrit les modifications directement dans le fichier tout en préservant le frontmatter, les sauts de ligne et le formatage d'origine, avec détection des conflits et sauvegardes des modifications retenues en cas de changement externe.

- Les projets enregistrés dans la barre latérale des sessions sont désormais organisés en dossiers au-dessus des sessions récentes, affichant leurs dernières conversations et un bouton pour démarrer une tâche dans ce projet. Les catégories et les dossiers peuvent être réorganisés par glisser-déposer, et les menus contextuels par clic droit permettent d'ouvrir, renommer, ajouter aux favoris, archiver, supprimer ou hériter des sessions.

- La prise en charge de l'application de bureau revient sur les Mac Intel (macOS x64) sans dépendances ONNX. La mémoire conserve la recherche lexicale, tandis que la recherche sémantique locale et le raisonnement automatique sont exclus sur le matériel Intel.

- Enregistrer sous n'écrase ni ne supprime plus le fichier de destination existant si le téléchargement échoue. La suppression d'un appareil associé depuis Réglages > Connexion est automatiquement réessayée lors de la reconnexion si le relais était temporairement indisponible.

- La lecture et l'édition de fichiers associent la réutilisation du cache et les index de plage à des versions de fichiers exactes et vérifiées. La suppression ou l'application de correctifs sur des fichiers de plus de 8 MiB dans apply_patch limite l'utilisation de la mémoire au lieu de lire les fichiers entiers, et les autorisations d'aperçu HTML local restent strictement cantonnées à leur session d'origine.

- Les valeurs de configuration par défaut résident désormais dans le code plutôt que dans les fichiers sur disque : les fichiers de configuration ne conservent que vos modifications personnalisées, permettant aux réglages inchangés d'adopter naturellement les valeurs par défaut des nouvelles versions.

- La consommation de ressources en arrière-plan est nettement réduite en période d'inactivité, avec moins de vérifications du démon, une surveillance des fichiers temporisée pour la recherche et des récapitulatifs quotidiens mis en cache pour les statistiques d'utilisation.

- Maj+Entrée insère fidèlement un saut de ligne dans la zone de saisie même après un caractère avec majuscule, et l'appui sur Entrée n'envoie plus prématurément lors de la saisie de texte coréen dans un IME.

- Passe de révision de la qualité des traductions sur l'ensemble des 11 langues prises en charge, corrigeant les libellés de l'interface et mettant à jour les boîtes de dialogue localisées.

## v1.0.12 - 2026-10-10

- Le journal des modifications de Réglages > À propos liste les notes de la version installée ;
  dans la v1.0.11, il s'arrêtait encore à la v1.0.10, aussi bien dans l'application de bureau que
  sur la page web distante.

- Le journal des modifications est disponible dans toutes les langues de l'application, et après une
  mise à jour, l'application affiche une seule fois les nouveautés de cette version.

- Le raisonnement automatique est activé par défaut sur les modèles compatibles : chaque message et
  chaque étape d'outil reçoit l'effort de raisonnement dont il a besoin. Son modèle se télécharge en
  arrière-plan à la première utilisation plutôt qu'au démarrage, et la carte Intégré affiche le
  modèle et sa base.

- Les liens de fichiers d'une conversation s'ouvrent à côté d'elle, dans le panneau latéral, sous
  forme d'onglets. Un nouveau lien remplace l'onglet d'aperçu, si bien que les liens n'accumulent plus
  les onglets ; un onglet est conservé dès que vous double-cliquez dessus, choisissez Garder ouvert
  ou modifiez le fichier. Huit onglets de fichiers au plus restent ouverts. Réglages > Général >
  Aperçu des liens désactive ce comportement.

- Les fichiers CSV et TSV s'ouvrent sous forme de tableau modifiable : copier-coller de cellules,
  ajout ou suppression de lignes et de colonnes, enregistrement avec Ctrl+S, et annulation ou
  rétablissement avec Ctrl+Z et Ctrl+Y.

- Les fichiers PDF et Office (Word, PowerPoint, Excel) s'affichent en aperçu dans le panneau latéral.
  Les pages Office se rouvrent instantanément, et un lien lance la conversion de son document dès que
  vous le survolez.

- Les conversations peuvent être mises en favori : les favoris restent en haut de la liste des
  sessions, et l'étoile apparaît lorsque vous survolez une ligne.

- La recherche trouve du texte dans les conversations passées. Une conversation supprimée ne laisse
  aucun résultat de recherche, quelle que soit la façon dont elle a été retirée.

- Faire défiler vers le haut pendant qu'une réponse est diffusée conserve votre position au lieu de
  revenir brusquement en bas.

- Les actions GitHub d'une réponse sont regroupées dans une seule carte GitHub, et la boucle de
  l'indicateur de réflexion ne saute plus à son redémarrage.

- Les comptes de fournisseurs affichent leur e-mail de connexion, et reconnecter le même compte
  conserve son nom et son historique d'utilisation au lieu d'ajouter une nouvelle entrée. La boîte de
  dialogue d'utilisation ne liste plus les comptes déconnectés.

- Un prompt retiré de la file d'attente vers le brouillon ne réapparaît plus après un redémarrage, et
  rouvrir rapidement l'application garde la conversation modifiable au lieu de l'ouvrir en lecture
  seule.

- Corrections de traduction : des libellés erronés, comme Git en italien, Models en vietnamien et
  Effort en chinois et en japonais, s'affichent désormais correctement.

- Dans l'interface web du téléphone, Entrée insère un saut de ligne et le bouton d'envoi envoie.

- Memory démarre sur les profils Windows dont le nom de dossier utilisateur n'est pas en ASCII simple.

- Mises à jour de sécurité des dépendances image-size et js-yaml (CVE-2025-71329, CVE-2026-84375).

## v1.0.11 - 2026-10-08

- Le navigateur intégré affiche de nouveau les pages sur les écrans Windows dont la mise à l'échelle
  dépasse 100 %, au lieu d'échouer avec « Browser display did not recover after the
  page changed » (#8). Les pages suivent aussi les changements d'échelle d'affichage, y compris
  les onglets qui n'étaient pas à l'écran à ce moment-là.

- Les fichiers Word, PowerPoint et Excel (.docx, .pptx, .xlsx, .xlsm) peuvent être
  joints aux messages et aux automatisations, et leur texte parvient à tous les modèles.
  Les types de fichiers qui ne peuvent pas être joints l'indiquent désormais et insèrent le chemin
  du fichier à la place ; les fichiers vides ou qui ne sont pas de vrais PDF sont rejetés avec
  un message clair.

- Les PDF et les images situés plus tôt dans une conversation sont toujours envoyés au modèle
  après le redémarrage de l'application. Les modèles sans prise en charge native des PDF reçoivent
  le texte du PDF. La lecture d'un PDF de plus de 100 pages renvoie ses premières pages sous forme de texte,
  et les PDF protégés par mot de passe ou invalides renvoient une erreur claire au lieu de
  casser les requêtes suivantes.

- Les images et fichiers renvoyés par les outils MCP parviennent au modèle sous forme d'images et de fichiers
  au lieu de texte encodé brut ; les médias non pris en charge ou trop volumineux sont décrits.

- Les résumés créés lors du compactage d'une longue conversation incluent désormais les messages
  longs et signalent les images et fichiers joints.

- Les modèles locaux en texte seul conservent le texte des documents joints, et les images
  antérieures deviennent une courte note au lieu d'interrompre la conversation.

- Des commentaires, avec captures d'écran facultatives, peuvent être envoyés depuis Réglages > À propos,
  et le journal des modifications peut aussi y être consulté.

- Les messages récents d'une conversation peuvent être retrouvés par leur sens dans le rappel de mémoire
  dès leur enregistrement.

- Les résultats de recherche ne sont réutilisés que tant qu'ils sont encore frais (#7), et une
  recherche de liste de fichiers faisant suite à une recherche de contenu renvoie des noms de fichiers au lieu du
  contenu précédent (#9).

## v1.0.10 - 2026-10-08

- Des fournisseurs d'API personnalisés peuvent être enregistrés dans les Réglages avec des adaptateurs
  de connexion propres à chaque fournisseur.

- Les codes QR de connexion à distance n'apparaissent qu'une fois le relais prêt, et les cartes
  d'appairage périmées sont effacées.

- Les alias de modèles évolutifs d'OpenRouter peuvent être sélectionnés et enregistrés pour Principal et les
  agents. Les derniers alias et les modèles stables ne sont plus masqués à tort
  en raison de l'ancienneté du catalogue, d'aperçus plus récents ou des limites de famille du sélecteur de modèle.

- L'initialisation du patch natif garde son processus actif tant que la vérification est
  en attente, ce qui évite une sortie prématurée lorsque le préchauffage et la vérification se chevauchent.

## v1.0.9 - 2026-10-07

- Les instructions communes et de projet parviennent à chaque nouvelle conversation, même quand
  l'extension Mémoire n'est pas installée ou est désactivée ; cet interrupteur ne
  concerne désormais que les outils de mémoire et de rappel. L'enregistrement d'une instruction n'attend plus
  plusieurs secondes le modèle d'embedding, les instructions sont transmises
  telles quelles, sans identifiants internes, et elles peuvent totaliser jusqu'à 32 Ko.

- La connexion à GitHub depuis les Réglages, ainsi que toute autre fonctionnalité qui lance un
  processus de terminal, fonctionne de nouveau dans l'application de bureau installée au lieu
  d'échouer avec « posix_spawnp failed ». Un compte GitHub supplémentaire obsolète conservé par
  gh ne fait plus indiquer « no account is signed in » après une connexion réussie.

- Browser Use et Computer Use ne demandent plus d'approbation avant leur premier
  appel dans une session, et `setup set_first_use_approval` a disparu.

- La carte d'approbation d'outil s'aligne sur les cartes empilées au-dessus de la saisie : l'icône
  d'avertissement, le titre et l'outil tiennent sur une seule ligne, la raison figure en dessous avec
  uniquement la commande, le chemin ou l'URL approuvés (ni ligne de dossier ni liste d'arguments),
  et Refuser se place discrètement à côté d'Autoriser.

- Les nouveaux modèles récupèrent leurs capacités depuis les catalogues des fournisseurs au lieu
  d'attendre une version : changements d'effort en cours de conversation sur la
  voie ChatGPT, Fast mode et réglages de cache sur la voie de l'API OpenAI, Fast mode sur
  Claude, et effort de raisonnement sur xAI. GPT-6.1 Sol et Claude Sonnet 5.5 sont
  désormais pris en charge, et le bouton Fast n'apparaît plus sur les modèles Claude qui
  ne peuvent pas l'utiliser.

- Claude Sonnet 5.5 affiche de nouveau ses notes entre les appels d'outils, et les modèles
  Claude Fable et Mythos peuvent utiliser la recherche web hébergée.

- La version client attendue par chaque fournisseur est mémorisée d'une exécution à l'autre, de sorte qu'un
  redémarrage ou un démarrage hors ligne ne retombe plus sur une ancienne valeur intégrée.

- Davantage d'erreurs « conversation trop longue » de GLM, Kimi, Qwen, MiniMax, xAI et
  d'autres backends déclenchent désormais le compactage au lieu de mettre fin au tour, et une
  surcharge de Claude survenant en pleine réponse suit les mêmes règles de nouvelle tentative et de repli qu'une
  surcharge au début d'une réponse.

- Les notices et erreurs ne s'empilent plus au-dessus de la saisie : les confirmations de commandes slash
  et les échecs du microphone, des pièces jointes et des commandes apparaissent comme des
  notifications, et la progression du téléchargement vocal ne s'affiche que sur sa carte des Réglages.
  Toutes les erreurs se présentent désormais de la même manière, sans carte encadrée, et les
  téléchargements de modèles locaux affichent une barre de progression pleine largeur sous leur ligne.

## v1.0.8 - 2026-10-05

- L'application macOS est signée avec un certificat Developer ID et notariée par
  Apple : une copie téléchargée s'ouvre donc sans avertissement Gatekeeper et la mise à jour
  automatique de macOS peut installer les nouvelles versions. Les invites du microphone et d'AppleScript
  expliquent désormais à quoi Mixdog les utilise.

## v1.0.7 - 2026-10-04

- Browser Use sur le téléphone diffuse la page du bureau en direct au lieu de
  rafraîchir des instantanés, et accepte les mêmes saisies souris, tactile, molette, clavier et
  IME que le volet du bureau. Lorsqu'un agent passe la main sur la page (par
  exemple un CAPTCHA), le téléphone l'ouvre aussi.

- L'activité des outils dans la transcription est plus facile à parcourir : chaque ligne commence par un
  court verbe, les lectures et recherches affichent des résultats par fichier, les listages affichent des lignes
  de fichiers, les commandes ont leur propre encadré, la sortie de `git diff` s'affiche comme un diff,
  et une page visitée par le navigateur obtient une carte qui la rouvre dans le volet.

- Les notifications de fin de tour arrivent plus vite, affichent du texte brut au lieu de Markdown
  non rendu, se terminent sur une phrase entière et ne sont plus retenues par
  les tâches shell d'arrière-plan de longue durée.

- Les sessions récemment utilisées s'ouvrent plus vite après un redémarrage et lorsqu'on y revient.

- L'outil setup peut gérer les comptes OAuth, les options développeur, les épingles de la barre
  d'activité et le serveur MCP d'un plugin, et les requêtes des sessions en volets scindés sont
  prises en charge. La fenêtre d'effacement automatique propre à un fournisseur remplace désormais la fenêtre globale.

- L'outil Git s'active partout où `git` est installé, sans installer
  d'extension. Les planifications et les webhooks sont toujours livrés à la session de l'application.

- L'interface de l'application reste à l'échelle de 100 %, les réglages enregistrés dans une autre fenêtre ou
  un autre terminal s'appliquent immédiatement, et les bordures, icônes, espacements de liste et
  entrées de boîtes de dialogue sont plus cohérents.

## v1.0.6 - 2026-10-03

- Les notifications push du téléphone restent silencieuses tant que l'application est à l'écran, suivent
  un abonnement que le navigateur renouvelle seul, et l'interrupteur se désactive lorsque
  les notifications sont bloquées dans les réglages système.

- L'application du téléphone ne reste plus sur son écran de chargement à son retour après
  une mise à jour du relais ; elle termine son chargement dès que le bureau se reconnecte, et
  un premier lancement rapide n'omet plus l'installation du service worker de l'application.

- Sur Android, le geste de retour ferme le panneau ou le menu ouvert sans
  faire clignoter la barre de navigation.

- Les onglets d'espace de travail, l'en-tête du panneau latéral et le bouton de nettoyage de Studio sont
  plus compacts, et l'onglet sélectionné ressort plus nettement.

- Les libellés d'utilisation sont plus courts, l'allocation à réinitialiser s'affiche par heure une fois
  qu'il reste moins d'un jour et ne dépasse jamais ce qui reste, et les traductions sont
  peaufinées dans toutes les langues.

## v1.0.5 - 2026-10-03

- L'application de bureau peut déclencher une notification du système, avec un son, lorsqu'un tour
  se termine par sa réponse finale, et la notification ramène à cette
  session.

- Les outils Office produisent des documents docx, xlsx et pdf à partir de HTML via une seule
  session de navigateur partagée.

- L'utilisation affiche des estimations de la valeur des quotas et des totaux par session.

- Les hôtes Browser Use et Computer Use sont plus robustes : transformations de cadres, confidentialité
  visuelle, captures d'écran en tuiles et reprise après échec.

- La vérification de syntaxe PowerShell ne confond plus les fragments verbe-trait d'union dans les
  chemins avec des cmdlets.

- `adm-zip` passe à la version 0.6.1 pour corriger CVE-2026-102282.

## v1.0.4 - 2026-10-01

- Les sélecteurs de modèle se rafraîchissent dès qu'un fournisseur change. Les connexions OAuth
  par navigateur (OpenAI, Grok, Cursor, Antigravity) et les changements de compte
  rechargent désormais le sélecteur immédiatement au lieu d'attendre un redémarrage, et un fournisseur
  connecté, supprimé ou changé dans une fenêtre rafraîchit aussi toutes les autres
  fenêtres de bureau et les téléphones appairés.

- La fermeture de la fenêtre ne demande plus quoi faire. Les Réglages proposent un choix « À la fermeture de la fenêtre »
  entre la réduction dans la zone de notification (par défaut) et
  la fermeture complète, l'icône de la zone de notification est disponible dès le lancement, et
  l'invite de confirmation de fermeture dans l'application a disparu.

- Les lignes d'agents de workflow se lisent partout de la même façon : une ligne sans modèle
  épinglé, y compris Recherche web, affiche « Par défaut », et les noms d'agents et les libellés
  de modèles restent non traduits. Les onglets d'espace de travail non sélectionnés reposent sur une plaque discrète
  au lieu de fins séparateurs.

- L'outil Objectif et la compétence goal-management décrivent les Objectifs comme une liste de tâches
  pour un travail approuvé mené sur plusieurs tours, et excluent les planifications récurrentes et les
  objectifs qui attendent des semaines des événements externes.

## v1.0.3 - 2026-10-01

- La génération de médias enregistre une ligne d'utilisation par tâche d'image ou de vidéo avec les
  jetons, images, secondes et coûts rapportés par le fournisseur, de sorte que les médias Gemini,
  Antigravity, Codex et xAI apparaissent dans les totaux d'utilisation et de coût aux côtés des
  modèles de texte. Les tarifs des médias proviennent du catalogue de prix publié.

- Arrêter et Reprendre de Computer Use se rétablissent proprement après un nettoyage échoué : les
  workers inactifs sont retirés au lieu d'expirer, et un Arrêter ou Reprendre de l'utilisateur
  efface l'ancien état « input not confirmed released ».

- Les sessions en attente de tâches shell d'arrière-plan s'affichent comme en attente plutôt qu'inactives,
  et l'indicateur de tâches shell n'affiche plus les tâches d'un propriétaire précédent ni ne perd
  les mises à jour arrivées pendant une interrogation. Les listes de sessions et d'agents évitent les
  redessins inutiles quand rien n'a changé. Le graphique d'utilisation, les pages de la barre, les onglets d'espace de travail,
  les listes d'extensions et les boîtes de dialogue ont un style rafraîchi.

- Les analyses grep et read identiques et simultanées partagent une seule analyse native, les
  résultats en cache sont invalidés par chemin après des modifications, et un patch annulé s'arrête
  avant d'écrire d'autres fichiers. La recherche du graphe de code fait correspondre les chemins Windows
  sans tenir compte de la casse, des séparateurs, des préfixes verbatim (`\\?\`) et UNC. Un
  hook pré-outil en échec bloque désormais l'outil au lieu de le laisser s'exécuter.

- La compétence browser garde les pages en arrière-plan sauf si la page elle-même
  est le livrable ou si l'utilisateur doit agir dessus. Le développement du bureau
  (`npm run dev`) et les scripts E2E directs Windows s'exécutent dans un profil isolé
  neuf sur le port CDP `9342`.

## v1.0.2 - 2026-10-01

- Les boutons de copie de la transcription peuvent écrire dans le presse-papiers depuis la fenêtre
  de bureau de confiance. Le texte des réponses, les blocs de code, la sortie des outils et les diffs par fichier
  ont une couverture de non-régression pour le texte copié exact, les nouvelles tentatives et le contenu changeant ;
  les lectures du presse-papiers et les autorisations pour d'autres fenêtres restent bloquées.

- Les commandes de modèle et d'effort ouvrent le sélecteur de modèle de la conversation en cours,
  et les agents désactivés conservent le modèle qui leur est sélectionné. Le tutoriel de démarrage
  explique la recommandation du modèle Maintainer, et les diagnostics couvrent désormais
  les fournisseurs locaux, les fonctionnalités intégrées, la voix et les plugins manquants ou invalides.

- Les liens de fichiers Windows gèrent les séparateurs encodés et les chemins contenant des espaces ou du
  texte coréen. Une mention de fichier dont la recherche initiale a échoué peut être cliquée
  pour réessayer. Tout sélectionner dans Studio inclut tous les éléments de l'onglet, et pas seulement
  les pages déjà chargées.

- Computer Use garde les références de capture alignées sur les relectures d'accessibilité,
  relie en toute sécurité les contrôles reconstruits uniquement lorsque leur identité observée correspond,
  et attend tant que le bureau d'entrée est verrouillé au lieu de traiter le verrou comme
  un échec de l'observateur.

- Les onglets d'espace de travail et le tutoriel de démarrage ont un style plus clair, la barre latérale
  des sessions démarre ouverte, et les groupes d'outils n'affichent plus le badge d'échec
  agrégé. Le texte des instructions de projet n'est plus ajouté au bloc d'environnement
  du prompt système. Les paquets publiés excluent les tests de développement imbriqués.

## v1.0.1 - 2026-09-30

- L'application de bureau sous Windows 11 s'affiche désormais dans un cadre de fenêtre Mica avec une interface
  plus calme et monochrome : les fenêtres contextuelles et les panneaux se distinguent par l'ombre plutôt que par des bordures,
  les sélections ne deviennent plus bleues, et l'accent est réservé à l'état en direct. Le texte
  suit une seule échelle typographique (des légendes de 12 px aux titres de page de 20 px et aux chiffres
  clés), l'onglet sélectionné est une carte surélevée, les boutons destructeurs restent
  neutres jusqu'au survol, et les graphiques d'utilisation et de contexte partagent une palette.

- La fermeture de la fenêtre demande une fois s'il faut garder Mixdog actif dans la zone de notification ou
  quitter complètement, et mémorise la réponse. Quitter alors qu'un agent travaille encore
  demande à chaque fois.

- L'utilisation de l'abonnement affiche la part de chaque modèle sous forme d'aire empilée sous la
  courbe du total, et sa carte au survol ne suit le pointeur qu'à l'intérieur du graphique.

- La conversation reste ancrée à son dernier message lorsqu'une carte change
  de hauteur pendant un défilement. Les fichiers SVG écrits par un agent apparaissent comme des résultats d'image
  et s'ouvrent dans la visionneuse du système, et les agents remettent les travaux visuels comme les
  SVG ou les pages HTML sous forme de fichiers enregistrés au lieu d'en coller le source.

## v1.0.0 - 2026-09-30

- La mémoire ne peut plus être mise hors service par une reconstruction du runtime. Un runtime de mémoire
  reconstruit est publié sous une nouvelle étiquette de version au lieu de remplacer les fichiers
  que vérifient les applications installées, un nouveau runtime s'installe à côté de celui en cours d'utilisation
  au lieu de le supprimer pendant que PostgreSQL en dépend encore, et deux
  processus installant en même temps ne suppriment plus le téléchargement l'un de l'autre. Les déploiements
  de développement local refusent de s'exécuter depuis une branche en retard sur son amont.

- Les cartes d'outils ne marquent plus les appels terminés comme échoués. Une commande dont la sortie
  contient une ligne `status:`, un `git diff --quiet` ou `git grep` qui signale une
  différence ou l'absence de correspondance, une recherche code_graph qui ne trouve aucun symbole, et la pagination
  de résultats tidy stockés s'affichent désormais comme terminés ; une commande git qui se termine avec un code non nul
  s'affiche comme une sortie, comme le shell ; et une commande de navigateur ou d'ordinateur arrêtée
  parce que l'utilisateur a repris la main s'affiche comme annulée.

- Moins d'appels d'outils échouent sur une faute d'argument au premier essai : l'outil git ajoute un
  `git` initial manquant, read déclare sa limite de 10 cibles dans son schéma, et
  un Objectif rempli de tâches terminées explique comment faire de la place pour de nouvelles. Les journaux
  d'échec enregistrent désormais les cibles de lecture et la taille totale des lots de chemins.

- Les requêtes sont facturées au palier avec lequel elles ont réellement été envoyées : les requêtes Fast et
  Priority utilisent leurs tarifs publiés, une requête Fast retentée en standard est facturée au tarif
  standard, et les variantes Cursor Fast sont facturées comme leur modèle du catalogue. Activer Fast met à jour
  immédiatement la ligne d'état.

- Les règles de validation des données Excel sont vérifiées avant la création d'un classeur, de sorte qu'un
  type de règle inconnu ou une borne manquante échoue d'emblée sur les deux backends. Le
  reflet d'activité en direct est une bande plus courte et plus pâle, et les noms de résumé d'outil utilisent
  la graisse moyenne.

## v0.9.175 - 2026-09-29

- Les agents Claude conservent désormais le cache de leur conversation pendant 5 minutes au lieu d'une
  heure. Lorsque la requête suivante d'un agent arrive après l'expiration de ce cache —
  après une longue compilation ou un long test, ou lorsqu'un agent terminé est repris — il
  compacte d'abord sa conversation, de sorte que la requête réécrit la conversation compactée
  au lieu de tout ce que l'agent avait accumulé. Dans une relecture de l'usage
  récent des agents Claude, cela a réduit le coût en jetons des agents d'environ un quart. Les sessions
  Lead sont inchangées.

- De nombreuses sessions exécutées en parallèle ne se ralentissent plus mutuellement. Les messages
  en attente sont conservés par session, les résumés de session et l'usage de la passerelle sont
  ajoutés au lieu d'être réécrits, les transcriptions stockées sont analysées hors de la boucle
  principale, et un cycle de mémoire en échec temporise au lieu de réessayer en boucle serrée. Quand le démon se termine, il enregistre pourquoi. L'hôte de sessions
  multi-processus distinct a disparu ; les sessions s'exécutent dans le démon lui-même.

- L'utilisation de l'abonnement enregistrée avant un changement de compte compte désormais pour le
  compte qui était utilisé au début de l'enregistrement. Grok, Claude et Cursor
  signalent leurs versions client actuelles au lieu de versions fixes.

- L'application de bureau n'affiche plus de session vide lorsque le démon livre
  son contenu juste après avoir répondu à la demande d'ouverture. Le script de démarrage de l'application empaquetée
  est autorisé par la politique de sécurité du contenu, et les vérifications de racine de projet,
  les erreurs de répartition du relais et la restauration de session du navigateur sont corrigées.

- Classeurs et documents modifiés sans Office : vider une cellule vide ne
  supprime plus la cellule suivante, la suppression d'un commentaire trouve les commentaires dont
  l'auteur est mis en forme, les parties liées par des chemins absolus se résolvent, et le texte qui
  ressemble à un motif de remplacement est inséré littéralement.

- Les runtimes téléchargés (PostgreSQL, pgvector, polices, FFmpeg) sont vérifiés
  par rapport à des sommes de contrôle figées avant utilisation. Les outils natifs corrigent une
  analyse d'identifiant de fenêtre qui pouvait couper un caractère multi-octet, un calcul de durée qui pouvait
  déborder, et un remplacement d'instantané qui pouvait laisser un fichier partiel.

## v0.9.174 - 2026-09-29

- La boîte de dialogue d'utilisation répond désormais à une seconde question : comment le quota d'un abonnement
  a été consommé. À côté de l'utilisation des jetons, un onglet Utilisation de l'abonnement suit les
  fenêtres de limite propres à chaque fournisseur — Codex, Claude, Grok, Cursor, Antigravity et
  OpenCode Go — à mesure qu'elles montent et se réinitialisent, avec les modèles qui ont fait bouger la jauge
  et l'historique des fenêtres précédentes. Mixdog enregistre chaque relevé de quota
  qu'il mesure ; une hausse sans requête Mixdog derrière elle s'affiche comme une utilisation extérieure à
  Mixdog, par exemple l'application web du fournisseur. Une jauge de fournisseur dans le menu
  d'utilisation ouvre directement son propre abonnement.

- `/doctor` fonctionne aussi dans l'application de bureau, sous forme de boîte de dialogue (également dans Réglages →
  Système → Doctor). Il exécute les mêmes contrôles d'état en lecture seule que la TUI, tous
  à la fois avec un délai par contrôle afin qu'un contrôle bloqué ne puisse pas masquer
  les autres, et chaque avertissement ou échec indique comment le corriger.

- Les nouvelles présentations PowerPoint sont conçues en HTML. Le modèle compose chaque diapositive en
  HTML et CSS, un Chrome ou Edge local l'affiche, et `author` transforme ce que le
  navigateur a dessiné en objets PowerPoint natifs et modifiables : zones de texte qui conservent
  les retours à la ligne du navigateur, formes, lignes, tableaux, graphiques et images.
  Le texte coréen se coupe là où un lecteur l'attend, un contrôle de géométrie refuse les diapositives
  dont les alignements déclarés ne peuvent pas être confirmés par le navigateur, et `render` affiche
  chaque page HTML à côté de son rendu PowerPoint. La voie par script subsiste pour les
  présentations qui veulent les dispositifs mesurés du kit, ou lorsqu'aucun navigateur local n'existe.

- L'insertion ou la suppression de lignes et de colonnes dans un classeur sans Excel
  réécrit désormais tout ce qui désigne ces cellules, comme le fait Excel : formules de
  chaque feuille, noms définis et zones d'impression, mises en forme conditionnelles,
  validations, séries de graphiques, sources de tableaux croisés dynamiques, filtres, liens, fusions, tableaux et
  dessins. Les cellules se déplaçaient alors que leurs références restaient en place, si bien qu'un
  total de rapport continuait à additionner l'ancienne plage et affichait 72 200 là où Excel affichait
  74 700. Une modification dont les références ne peuvent pas être réécrites est refusée, avec
  la liste, avant que quoi que ce soit ne change.

- Les PDF et les bandes de feuilles de calcul composées gardent les dates, heures, fractions et
  montants coréens sur une seule ligne. « 10월 14일 », « 14시 30분 », « 3분의 1 », « 12만 6천 원 » et
  « 24억 원 » ne se coupent plus au milieu, ce qui séparait une date de décision ou
  une économie sur deux lignes.

- Les fichiers Office sont identiques, qu'ils soient produits par Microsoft Office ou par le
  rédacteur portable intégré. Une longue comparaison côte à côte des deux a aligné
  l'espacement, le mode de compatibilité et les tableaux de Word ; l'ajustement automatique, les retraits,
  les bordures, la mise en page d'impression et les graphiques prédéfinis d'Excel ; le retour à la ligne coréen,
  les polices d'Asie de l'Est, les pieds de page, les recadrages de couverture, les ombres et la transparence de PowerPoint ; et l'alignement
  et les largeurs de tableau des PDF. Les contrôles de relecture signalent les mêmes problèmes sur les deux
  backends, les graphiques Excel peuvent lire la plage d'une autre feuille, et `set_chart_data`
  conserve les liens et les noms de séries d'un graphique.

- Computer Use fonctionne sur macOS et Linux. Les versions de bureau pour ces systèmes
  embarquent un backend natif qui parle le protocole de l'hôte Windows et applique
  les mêmes listes d'actions et limites. Une séquence peut aussi désormais agir sur plusieurs
  éléments d'une même observation : chaque étape suivante revérifie son élément par rapport à
  l'arbre d'accessibilité en direct, et la chaîne s'arrête en cas de changement de fenêtre, d'échec, ou d'élément
  désactivé ou hors écran.

- L'application du téléphone s'ouvre et se reconnecte plus vite et transfère bien moins de données. La
  transcription s'affiche juste après la première synchronisation, les courtes reconnexions reprennent
  par deltas au lieu d'une resynchronisation complète, le téléphone ne reflète que l'onglet qu'il affiche,
  la revue de tour repliée lit les noms et nombres de fichiers sans le texte des patchs,
  et les recherches de projet lentes ne retardent plus les autres appels. Une application de téléphone laissée
  ouverte vérifie la présence d'un nouveau déploiement quand elle revient au premier plan,
  et en adopte un hors écran, même en plein tour.

- Le démon utilise moins de mémoire et se bloque moins : les sessions n'enregistrent que ce qui a
  changé, le registre d'utilisation travaille hors du thread principal, les verrous de fichiers et les appels git
  ne le bloquent plus, et les longues transcriptions se paginent par pas de 1 Mo. Le bureau
  et le téléphone affichent le Markdown en flux continu et le défilement tactile avec moins de recalculs de mise en page,
  et la transcription de l'application web ne tremble plus pendant la mesure des lignes.

- La saisie vocale indique qu'elle se prépare jusqu'au début réel de la capture, préchauffe
  la transcription pendant que vous parlez, et transcrit plus vite sans bloquer
  l'application.

- Les résultats d'outils coûtent moins de jetons au modèle. `read` renvoie ses lignes sans
  numéros de ligne — la TUI et le bureau dessinent toujours la gouttière — soit environ 16 %
  de jetons en moins sur les sessions enregistrées ; les notices du shell et des tâches sont plus courtes ; et
  les modifications rapportent des chemins relatifs au répertoire de travail.

- Le compactage emporte moins de matériel périmé dans les grandes fenêtres de contexte. La
  conversation verbatim et l'historique récent des outils conservés lors d'un Compacter sont
  plafonnés à 20 000 jetons au lieu de croître avec la fenêtre. Un instantané de navigateur
  ou une observation de bureau remplacé par une observation plus récente de la même page ou fenêtre
  ne conserve que son résultat et un pointeur vers l'original archivé,
  et les réponses plus anciennes abandonnent leur relecture opaque du fournisseur tout en conservant leurs appels
  d'outils et leurs résultats.

- Un fournisseur brièvement indisponible ne met plus fin au tour dès que
  ses propres nouvelles tentatives sont épuisées. Tant que rien n'est parvenu à l'écran, le tour
  attend encore quelques cycles de récupération, de 15 secondes jusqu'à une minute,
  et suit le Retry-After propre au serveur. Lorsqu'un flux est coupé alors que les arguments d'un appel
  d'outil arrivent encore, cet appel n'est pas exécuté, et le modèle
  est invité à répartir le contenu sur des appels plus petits au lieu de le renvoyer
  en entier.

- OAuth Cursor et Antigravity (Gemini) sont des interrupteurs distincts sous Réglages →
  Développeur, et chacun ne s'active qu'après confirmation du risque de restrictions de compte
  qu'implique l'usage de ce fournisseur via OAuth. La variable d'environnement
  `MIXDOG_DEV_PROVIDERS` ne les active plus.

- La conversation ne saute plus quand les barres au-dessus de la zone de saisie s'ouvrent ou
  se ferment : elles glissent par-dessus le contenu au lieu de décaler la transcription de
  toute leur hauteur d'un coup, et l'ouverture d'une session n'affiche plus brièvement un compteur de revue de tour
  qui disparaît un instant plus tard.

- Renommer un fichier ou un dossier dans l'explorateur conserve ses onglets d'éditeur ouverts sur
  le nouveau chemin. Un fichier comportant des modifications non enregistrées est refusé tant qu'il n'est pas enregistré, puisque son
  tampon appartient à l'ancien chemin.

- Studio nettoie en masse : les éléments sélectionnés, tout ce qui précède une date,
  les entrées dont les fichiers ont disparu, ou tout un type. Réglages → À propos affiche une
  adresse de support avec des boutons Copier et E-mail, et la boîte de dialogue Effacer les données de navigation du
  navigateur intégré a été supprimée.

- Un tour d'objectif automatique qui n'appelle aucun outil attend désormais au lieu de relancer
  une invite.

## v0.9.173 - 2026-09-22

- Un message en file d'attente restauré conserve le texte confirmé par le démon. Restaurer un message
  publie deux fois d'affilée — d'abord l'estimation locale, puis la réponse du démon
  un instant plus tard — et les deux étaient estampillées avec l'horloge. Lorsqu'elles
  tombaient dans la même milliseconde, l'invite traitait la seconde comme la première et
  gardait l'estimation, si bien qu'un message modifié pouvait revenir subtilement faux. L'invite
  suit désormais le texte lui-même, et pas seulement l'estampille.

- Sauter deux fois en un instant ne perd plus le second saut. Deux demandes « aller à cette
  ligne » dans la même milliseconde portaient la même estampille, et l'éditeur ne lisait que
  l'estampille, de sorte que la seconde était ignorée et le curseur restait
  sur la première ligne.

- Une recherche qui plante n'emporte plus tout le moteur de recherche avec elle. Le
  moteur savait déjà répondre à une mauvaise requête par une erreur et continuer à
  servir, mais la version livrée était compilée de sorte que tout plantage tuait le
  processus — perdant toutes les autres recherches en cours et l'index de fichiers à chaud. Il
  survit désormais, répond à cette seule requête par une erreur, et conserve
  ses caches. Si un plantage survient pendant la collecte des fichiers, les
  chemins collectés sont tout de même publiés au lieu de disparaître discrètement de
  la réponse.

- Appliquer et Supprimer sur une ligne de fournisseur local sont sur la même ligne. Ils différaient
  de deux pixels parce que la ligne mélangeait un champ plus haut avec un bouton plus court.

- Le nettoyage du code vous avertit quand un outil n'est pas celui que vous croyez. Si un
  formateur ou un linter du même nom est accessible sur votre machine mais n'est
  pas celui que Mixdog exécute, le rapport nomme désormais les deux, avec leurs versions —
  exécuter cet autre binaire ne dit rien du résultat qui vous a été présenté. Une exécution de nettoyage
  sépare aussi les constats dans les fichiers que vous avez déjà touchés des constats dans
  des fichiers non touchés du dépôt, de sorte qu'appliquer les corrections à un dossier entier ne
  réécrit plus des fichiers que vous ne vouliez pas modifier.

- La mise à jour de votre application installée ne s'arrête plus parce que votre antivirus a supprimé un
  fichier que la mise à jour écarte de toute façon. La préparation dépaquetait toute l'application installée et
  supprimait la partie qu'elle allait remplacer ; un seul fichier du moteur de rendu mis en quarantaine
  suffisait à interrompre le déploiement.

## v0.9.172 - 2026-09-21

- Une page ne s'ouvre plus en annonçant des téléchargements qu'elle n'a jamais effectués. Les fichiers enregistrés
  appartiennent à la session, mais chaque page suivait ce qu'elle avait signalé en
  partant de zéro, si bien que chaque page ouverte ensuite accueillait l'appelant avec tout l'arriéré
  — une page de recherche signalant un fichier qu'un autre onglet avait enregistré quelques minutes
  plus tôt. Une nouvelle page démarre en connaissant déjà ce qui s'est passé avant son existence ;
  un fichier enregistré pendant qu'elle est ouverte lui parvient toujours.

- Les défauts propres au navigateur ne passent plus pour ceux de la page. Un appel CDP expiré,
  un cadre enfant qui n'a pas pu être attaché, une interception à laquelle il n'a pas été possible de répondre — tous étaient
  consignés comme erreurs de console de la page, si bien qu'une réponse sur un site sain pouvait
  s'ouvrir sur `CDP Runtime.evaluate timed out` comme si le site
  l'avait consigné. Ils restent lisibles via `console`, marqués `[browser]`, et
  ne comptent plus parmi les erreurs dont une page est responsable.

- Un délai atteint derrière une boîte de dialogue ouverte le dit. Un alert, confirm ou prompt
  gèle le thread principal de la page, si bien que l'appel suivant mourait sur son délai
  sans rien d'autre que l'échéance — et la nouvelle tentative évidente expirait de la même façon. L'erreur
  nomme désormais la boîte de dialogue et son texte, et indique d'y répondre avec
  `handle_dialog` avant d'agir de nouveau sur la page.

- Un changement de route côté client reçoit pour réponse l'écran qu'il a produit, et non celui
  que l'appelant a quitté. Les applications monopages déplacent l'adresse avec `history.pushState`
  et affichent la nouvelle vue un instant plus tard ; aucun document ne se charge, donc la stabilisation voyait
  une page calme et revenait aussitôt — et un `expect.url` était satisfait par la nouvelle
  adresse avant que quoi que ce soit ne soit dessiné. Cliquer sur « Learn » sur react.dev répondait avec
  la page d'accueil sous l'adresse `/learn`. Lorsqu'une action change l'adresse
  sans chargement, la réponse attend désormais que la page se calme et une condition
  d'URL ne peut plus écourter cette attente. Mesuré sur le banc d'essai sur appareil réel :
  les latences de navigate, click et snapshot sont inchangées, car seuls les changements de route dans le même
  document subissent l'attente supplémentaire.

- Le détail d'un WebSocket montre la requête d'upgrade réellement envoyée. Seules l'adresse
  et la réponse de la poignée de main étaient enregistrées, si bien que `network` répondait par une section
  d'en-têtes de requête vide — alors qu'un upgrade refusé s'explique généralement
  par `Origin`, `Sec-WebSocket-Protocol` ou un cookie. Les identifiants restent masqués.

- Un clic qui ouvre un onglet n'est plus signalé comme un clic sans effet.
  Un lien `target="_blank"` laisse le document courant intact, si bien que la réponse
  indiquait « No observable change » et invitait l'appelant à chercher un élément
  masquant — alors que la page qu'il venait d'ouvrir figurait dans `list_tabs` sans être mentionnée.
  La réponse nomme désormais la page ouverte et la façon d'agir dessus.

- `drag` accepte des cibles sans instantané comme toutes les autres actions de pointeur. Ses deux
  extrémités n'acceptaient que des refs ou des coordonnées brutes, et les éléments qu'une page rend
  déplaçables — cartes, lignes de liste, zones de dépôt — n'ont souvent aucun nom accessible et
  donc aucune ref, de sorte que déplacer l'un d'eux exigeait d'abord de s'appuyer sur un instantané visuel même
  quand le sélecteur CSS était connu. `target` et `dropTarget` désignent désormais les deux
  extrémités, résolues ensemble en une seule observation ; les refs et coordonnées fonctionnent
  comme avant, et les deux extrémités doivent toujours être adressées de la même façon.

- Un fichier enregistré n'est plus annoncé comme une requête échouée. Une adresse qui
  se transforme en téléchargement annule sa propre navigation, et Chromium signale cette
  annulation sous la forme `net::ERR_ABORTED`, si bien qu'une réponse qui listait le téléchargement
  le listait aussi comme un échec réseau récent. Les requêtes annulées — téléchargements, fetches
  abandonnés par la page, navigations remplacées par une autre — restent lisibles via
  `network` mais ne sont plus avancées d'office comme des fautes de la page ; une requête qui a
  réellement échoué l'est toujours.

- Une réponse `brief` ne transforme plus un seul champ rempli en changement sur toute la page.
  Elle compare avec la précédente observation de l'appelant, et lorsque cette observation
  était plafonnée ou filtrée, elle n'avait jamais rapporté le reste de la page — si bien que chaque
  élément extérieur à elle était listé comme « changed or new ». Remplir trois cases d'un
  formulaire répondait par quinze éléments, et taper un mot de recherche répondait par cent quarante-six.
  La réponse distingue désormais ce que l'action a manifestement changé de
  ce que l'observation précédente n'avait simplement pas couvert, et indique
  quelle part de la page cette observation contenait. Rien n'est omis dans les deux cas.

- Les en-têtes de requête dans `network` sont ceux qui ont réellement été envoyés. Chromium
  signale d'abord un jeu provisoire puis ajoute la langue, l'encodage, les indications client et
  les cookies ensuite, si bien que le détail d'une requête pouvait montrer deux en-têtes et laisser croire
  que la page n'avait jamais demandé de contenu coréen. Le jeu ultérieur est fusionné ;
  les identifiants sont toujours nommés et jamais affichés. Les noms d'en-têtes ne sont pas sensibles à la casse
  et les deux rapports les écrivent différemment, donc la fusion conserve une seule entrée par
  en-tête — l'orthographe et la valeur qui sont passées sur le réseau — au lieu de lister
  `User-Agent` et `user-agent` comme si la requête portait les deux.

- Les sites voient Browser Use comme la version de Chrome qui les affiche. La chaîne d'agent
  portait encore la version de l'application de bureau et le runtime Electron, alors que les
  indications client reçues par les mêmes pages ne nommaient que Chromium ; GitHub répondait
  à cette contradiction par un mur de connexion sur un dépôt public. La partition du navigateur
  présente désormais la chaîne Chrome simple — une empreinte de moins, et
  moins de détours « navigateur non pris en charge » — et un agent utilisateur émulé l'emporte toujours
  lorsqu'une tâche en demande un.

- Les pages qui attachent sans cesse des cadres peuvent de nouveau être observées. Les portails et les pages d'accueil de journaux
  ouvrent des emplacements publicitaires et des widgets par rafales, et un instantané commencé
  au milieu d'une rafale abandonnait avec « frame topology changed during observation » —
  de façon reproductible, au premier et au second essai. Les observations n'ont aucun effet de bord,
  donc le collecteur attend désormais brièvement que la rafale se calme et relit,
  jusqu'à un petit plafond, au lieu de renvoyer une erreur à l'appelant pour une page
  simplement occupée. Quand une lecture échoue encore, la réponse indique désormais que la page est
  chargée et que seule sa lecture a échoué, de sorte que l'étape suivante est d'observer
  de nouveau plutôt que d'abandonner une page qui va bien.

- Une page ne signale que ses propres échecs. Les requêtes et erreurs de console du
  document précédent restaient dans les registres, si bien qu'un instantané d'une page saine pouvait
  lister des requêtes abandonnées du site visité avant elle, et `console` sur une
  page propre pouvait répondre avec les erreurs de la page précédente — deux cas envoyant
  le lecteur à la recherche d'une faute qui n'existait pas. Le chargement d'un nouveau document les efface ;
  naviguer dans le même document les conserve, car rien n'a été rechargé.

- Les courses d'affichage de Browser Use ne sont plus des échecs. Une capture qui perd face à
  une navigation ou à un redimensionnement de fenêtre répond désormais par un marqueur de rééchantillonnage au lieu d'
  une erreur, car le volet allait de toute façon redemander ce
  que la page affiche ensuite. La navigation ordinaire remplissait le journal de l'application d'échecs de
  capture — dix-sept dans une exécution du banc d'essai, aucun désormais — et un téléphone appairé
  signalait la même course comme « could not connect to browser screen » ; il
  rééchantillonne maintenant à la cadence active et ne signale qu'un affichage qui
  cesse réellement de progresser.

- Effacer les données de navigation de Browser Use. Le volet du navigateur a un bouton gomme qui
  supprime le cache, les données stockées par les sites sur cet appareil et les cookies, chacun
  comme une décision distincte : le cache est présélectionné parce que le perdre ne coûte qu'un rechargement
  plus lent, alors que les cookies vous déconnectent de tous les sites et ne sont jamais le choix par défaut.
  Chaque périmètre est effacé séparément, de sorte qu'un échec est signalé comme un échec
  au lieu de disparaître derrière les périmètres qui ont fonctionné. Effacer les cookies réécrit aussi
  le fichier scellé qui transporte les connexions de session d'un redémarrage à l'autre, de sorte qu'une
  connexion effacée ne revient pas à la prochaine ouverture de l'application — et si
  ce fichier ne peut pas être réécrit, les cookies sont signalés comme non effacés plutôt que
  comme effacés. Jusqu'ici la partition partagée grossissait sur le disque sans aucun moyen
  de récupérer l'espace.

- Les métriques `performance` de Browser Use rapportent la mémoire du processus qui peint
  la page, et pas seulement le tas JavaScript : une page dont les images et les calques occupent
  la mémoire semblait auparavant petite. Le relevé nomme le processus, puisqu'un seul
  moteur de rendu peut peindre plusieurs pages du même site.

- La politique de domaines de Browser Use couvre les connexions pair à pair. Lorsqu'un opérateur
  restreint les domaines qu'une page peut atteindre, WebRTC ne contourne plus le
  filtre via STUN et TURN : les connexions pair à pair sont refusées dans la page et
  dans chaque cadre enfant. Sans politique de domaines rien ne change, et cela
  reste un confinement du code de la page et non une frontière réseau.

- Captures d'écran d'éléments dans Browser Use. `snapshot mode=visual` accepte `ref` ou
  `target` et renvoie cet élément comme image à part entière. Le cadre est mesuré en
  pixels CSS du document supérieur — les cadres du même processus intègrent leur décalage côté
  page, un cadre inter-origine ajoute le décalage de sa session sans le test de
  collision qui protège la saisie, car une image n'envoie rien et un cadre
  sous transformation CSS en mérite quand même une — et le recadrage est mis à l'échelle par le
  rapport image/fenêtre d'affichage, de sorte qu'il tient
  sur un affichage zoomé ou haute densité. Un élément plus haut ou plus large que la fenêtre
  est découpé dans la capture du document au lieu de la fenêtre d'affichage, de sorte qu'un long tableau
  ou article arrive entier au lieu de s'arrêter au pli ; seule une page trop
  grande pour être capturée se rabat sur la partie visible, et le signale. L'image est
  réservée à l'inspection : elle n'est jamais liée comme ancrage de coordonnées, car la ref
  reste le moyen d'agir sur l'élément. `mode=semantic`, `fullPage` et
  `format=pdf` refusent une cible au lieu de l'ignorer.

- Fidélité de saisie de Browser Use. `drag` mène désormais à terme le glisser-déposer HTML5 propre à une page :
  l'interception du glisser par Chromium transmet la charge utile que la page a démarrée et
  le geste se termine par `dragEnter`/`dragOver`/`drop`, ce qu'écoutent réellement une
  carte kanban, une liste triable ou une zone de dépôt de fichiers ;
  les pages qui ne suivent que les événements souris gardent l'ancien chemin. `type` envoie un
  véritable événement de touche par caractère au lieu d'insérer toute la chaîne, de sorte que
  l'autocomplétion pilotée par frappe et les listes combinées réagissent, tandis que les caractères
  hors de la disposition US (coréen, emoji) sont toujours insérés comme texte. `press`
  envoie les codes de touches US pour la ponctuation (`.` valait Suppr, `-` valait Inser),
  empêche un raccourci de taper un caractère, et ne déduit plus Maj d'une
  lettre majuscule, ce qui avait transformé `Control+A` en `Control+Shift+A`.
  `upload` dépose des fichiers sur un élément qui n'ouvre jamais de sélecteur de fichiers, avec une
  protection qui neutralise un dépôt non géré — sinon le navigateur navigue
  la page vers le fichier déposé — et signale clairement quand rien ne l'a accepté.

- Fidélité d'observation de Browser Use. `scroll text=` cherche dans les cadres et les racines
  shadow comme `read` et `expect`, choisit une correspondance parmi eux, et ne
  défile plus vers un élément replié. `expect.text` normalise les espaces
  au sein d'une ligne mais conserve les sauts de ligne, de sorte que le balisage indenté correspond tandis que deux
  blocs distincts ne fusionnent jamais en une seule phrase. Les diagnostics de console conservent
  ce qu'une page a consigné : les arguments objet arrivent sous forme d'aperçu lisible au lieu
  d'un message vide, les entrées nomment le script et la ligne qu'un lecteur
  ouvrirait, et un `throw` nu non capturé porte sa position. Les instantanés marquent
  `aria-hidden`, un `select` natif en échec liste les options qu'il a trouvées, et
  `aria-labelledby` se résout à l'intérieur d'une racine shadow.

- Browser Use compte les diagnostics qu'il n'a pas pu faire tenir. Un rapport de page affiche les
  trois erreurs de console et échecs réseau les plus récents, qui passaient pour toute l'histoire :
  douze échecs arrivaient comme trois. Le rapport nomme désormais le total et
  renvoie vers `console` ou `network` chaque fois que la liste est plafonnée.

- Browser Use reconnaît qu'un extrait de page s'arrête trop tôt. Le texte visible d'un
  instantané est plafonné, et le rapport disait seulement « condensed », si bien qu'un long article
  se lisait comme si l'extrait était toute la page. Les deux chemins d'instantané — la capture d'accessibilité
  et le repli DOM — marquent désormais un extrait tronqué, et le rapport indique la quantité qu'il porte
  et précise que la page en contient davantage.

- Les pièces jointes rapportent la taille de l'image qu'elles ont réellement produite. Ajuster une
  image à un budget de patchs de vision rogne les bords un par un, ce qui peut demander
  une boîte que l'image ne remplit pas ; le rendu sortait alors plus petit
  que la taille rapportée à côté, et les coordonnées mappées via cette taille
  étaient décalées. Le redimensionnement rapporte désormais les dimensions de l'image produite.

- Browser Use indique où un script de page a échoué. `evaluate` ne gardait que la première
  ligne de l'erreur du navigateur, si bien qu'un script de plusieurs lignes signalait
  `TypeError: ...` sans rien pour le localiser. L'échec porte désormais
  le cadre de pile le plus interne, et le banc d'intégration fige la position
  que signale un throw sur une ligne ultérieure.

- Browser Use nomme un PDF au lieu de signaler une page vide. L'ouverture d'un lien
  vers un PDF validait l'adresse, mais l'invité n'a pas de visionneuse pour cela, donc
  l'instantané montrait une page sans titre ni texte avec du bruit de console sur une feuille de style
  de visionneuse bloquée — rien qui dise ce qui s'était passé. Le rapport de page
  indique désormais que le document est un PDF que ce navigateur ne peut pas afficher et que
  le fichier doit être lu depuis son URL, et les échecs que les composants intégrés de Chromium
  lèvent pour leurs ressources `chrome-extension://` n'apparaissent plus
  comme des erreurs de console ou réseau de la page. Le banc d'intégration
  couvre la navigation, le rapport silencieux et un instantané ultérieur de la page.

- Browser Use cesse de renvoyer `close_tab` à l'onglet visible. `list_tabs`
  affiche la page visible avec un identifiant de page ordinaire, si bien que viser `close_tab` dessus
  recevait la réponse `unknown background tab "p12"; call list_tabs` — le
  listage qui avait fourni l'identifiant. Le refus indique désormais que la page appartient au
  panneau du navigateur et suggère de la faire naviguer ailleurs ou `hide`, et
  les noms sans rapport signalent toujours un onglet d'arrière-plan inconnu.

- Browser Use indique ce qu'une confirmation de départ a réellement fait. Une page qui protège
  un travail non enregistré arrêtait une navigation par une boîte `beforeunload`, et la
  réponse demandait `handle_dialog` — mais Chromium répond lui-même à cette confirmation,
  si bien que l'appel revenait toujours « no JavaScript dialog is currently
  open » alors que répéter la navigation répétait la même instruction. La
  réponse indique désormais que la navigation a été abandonnée et que la page est restée,
  qu'il n'y a plus rien à répondre, et que le travail contenu dans la page doit être
  terminé ou abandonné d'abord ; le banc d'intégration couvre toute la séquence,
  y compris la navigation qui aboutit une fois la protection levée.

- L'émulation de langue de Browser Use atteint le serveur. `emulate locale` ne réglait que
  `navigator.language`, si bien que la page continuait à demander l'ancienne langue et
  les sites négociaient un contenu que l'émulation contredisait ; elle transmet désormais la
  langue aussi comme `Accept-Language`, et l'effacer rétablit la négociation propre du navigateur.

## v0.9.171 - 2026-09-18

- Reprise de publication : l'artefact du relais de production préparé est identifié par l'exécution
  seule (`production-relay-<run_id>`) et est téléversé avec `overwrite: true`. Le
  nom portait la tentative d'exécution, mais une réexécution partielle conserve le job réussi
  `stage-production-web-relay` tout en réexécutant
  `deploy-production-web-relay` comme dépendant du job en échec, si bien que l'artefact
  propre à la tentative n'existait jamais et que le déploiement mourait sur « Artifact not
  found » avant d'atteindre la production. C'est exactement ainsi que la v0.9.170
  a publié sa version GitHub et son paquet npm sans déployer le relais
  web. `overwrite: true` évite qu'une réexécution complète, où le job de préparation
  s'exécute de nouveau, n'entre en collision avec l'artefact de la tentative précédente, et la porte
  de publication vérifie à la fois le nom et l'écrasement.

## v0.9.170 - 2026-09-17

- Consolidation du prompt système. Chaque règle a désormais un seul propriétaire : la couche
  partagée (`rules/shared/*.md`) ne contient que la politique des outils et s'ouvre sur
  `# Tool Calls` (regroupement d'abord ; `05-parallel-calls.md`), le rôle Lead tient
  en un seul fichier (`rules/lead/LEAD.md` : communication avec l'utilisateur, briefing des agents et
  notifications de fin derrière `<!-- tools: agent -->`, ton), et le contrat
  commun des agents tient en un seul fichier (`rules/agent/AGENT.md` : chaîne de
  commandement, pas d'auto-vérification, anglais, forme de la remise). `00-general.md`,
  `02-persona.md`, `lead-brief.md`, `00-core.md`, `00-common.md` et
  `75-goal.md` ont disparu — leurs phrases survivantes ont été déplacées vers le fichier qui
  en est propriétaire, et les phrases qu'une description d'outil énonce déjà (`load_tool`,
  `Skill`, `goal`, l'approbation de `memory`, `task wait`, le plan de `code_graph`, la
  forme d'appel de read, le routage Git, le routage browser/computer) ne sont énoncées que
  là. La priorité dépend du rôle : la dernière demande explicite de l'utilisateur pour Lead,
  le dernier briefing de Lead pour les agents. La règle de préambule de Lead porte désormais
  sa raison (l'utilisateur ne voit que votre texte) et demande une ligne, pas un nombre
  de mots ; la règle de briefing précise qu'un agent ne voit jamais la conversation, que
  les constats sont synthétisés en chemins, lignes et modification exacte (jamais « sur
  la base de vos constats »), et que le résultat d'un agent n'est jamais prédit.
  Les règles sur les actions destructrices, qui étaient réparties sur quatre sections, tiennent dans une seule
  section `# Destructive Actions`. Les fichiers de rôle (`agents/*/AGENT.md`) abandonnent les
  phrases sur les blocages et la remise que possède le contrat ; `maintainer` gagne un frontmatter
  de nom et de description. Styles de sortie : le titre `## Depth` remplace
  `## Depth Variation`, et la formulation des rapports d'avancement vit uniquement dans les règles de Lead.
  Le workflow Default ne porte plus le paragraphe de repli du relecteur ;
  il accompagne le bloc du mode d'orchestration que les modes de délégation
  injectent. Descriptions d'outils : `edit` ne renvoie plus vers `apply_patch`
  sur les surfaces qui l'ont filtré, `shell` indique que Git passe par `git` uniquement quand
  cet outil est présent, `read`/`grep` abandonnent les plafonds d'octets que le runtime signale
  de toute façon, `code_graph` indique que `symbols` est le plan. Les fournisseurs qui
  livrent eux-mêmes le rappel de tour (`anthropic-oauth` sous forme de message système limité au tour,
  `cursor` via son relais) déclarent `deliversRoundReminder`
  pour que le canal du runtime reste silencieux — les sessions Cursor ne reçoivent plus
  deux fois par tour le rappel de regroupement. La vérification de provenance de l'incitation au regroupement
  normalise les séparateurs de chemin et accepte un répertoire affiché comme préfixe d'un
  chemin plus profond dans le résultat précédent, de sorte qu'un appel de suivi sur un chemin que le dernier
  résultat a révélé ne passe plus pour un appel isolé sans rapport (deux
  faux positifs par session auparavant). Le schéma de route `setup` indique
  `contextPercent` comme entier borné (l'exécuteur exige toujours un
  multiple de 10), de sorte que Gemini ne reçoit plus un substitut d'énumération
  non représentable. Les attentes de tests périmées laissées par le commit de regroupement
  sont mises à jour, et deux tests dépendant du temps ou de l'environnement sont rendus
  déterministes. La compétence de projet `gamerscroll-article` est limitée à
  son projet.
- Les versions GitHub portent désormais la section CHANGELOG.md de la version comme
  notes, suivie du lien de comparaison ; le brouillon s'appuyait auparavant sur les notes
  générées par GitHub, qui ne listent que les PR fusionnées et laissaient la page
  avec un simple lien `Full Changelog` parce que Deploy valide directement sur main.
- Regroupement des outils : après trois cycles d'appels d'outils consécutifs comportant un appel unique d'un même outil dont les
  appels n'avaient pas besoin les uns des autres (aucun argument tiré du résultat précédent,
  aucune étape ordonnée après une mutation ; un autre outil relance la série,
  donc read → shell → apply_patch n'est jamais signalé ; les attentes de tâches, Computer Use,
  les étapes de navigateur et les chargements de schémas/compétences ne comptent jamais), ou un
  cycle d'appels du même outil qui ne diffèrent que par un champ tableau,
  le runtime ajoute un court `<system-reminder>` nommant les arguments tableau
  de la surface d'outils de la session ; il se répète chaque fois que le motif revient et seul un cycle regroupé
  l'efface (tracé comme `batching_nudge`). Un `read` d'un seul fichier juste après
  un cycle grep/code_graph/glob/find qui a localisé plusieurs fichiers reçoit
  l'ensemble localisé sous la forme qu'accepte un seul appel `read`
  (`[{file_path, offset, limit}, …]` ; un read par fichier dans la même réponse
  pour les fournisseurs dont le schéma de read n'accepte que des chaînes de chemin), tracé comme
  `located_sites` : une session Gemini 3.8 Flash enregistrée a localisé des fichiers avec
  grep 13 fois et les a pourtant lus une fenêtre à la fois (63 lectures, 20 des
  28 fichiers lus deux fois ou plus). Les descriptions de `read` et `grep` disent désormais
  ce qu'est le lot — tous les fichiers et plages que vous allez toucher, avant de modifier,
  en un seul appel — et le pied de page des lectures fenêtrées demande une seule lecture plus large au lieu de
  la fenêtre suivante. Les règles partagées énoncent désormais une seule fois l'ordre de travail
  sur les fichiers (`# Tool Calls` : énumérer seulement si le périmètre est inconnu → localiser
  tous les sites → un seul cycle de lecture de fenêtres `{file_path, offset, limit}`, ≤10 par
  appel → toutes les modifications dans une réponse → une vérification) et suppriment les
  phrases qui en disaient des parties à trois endroits ; les descriptions de `read`,
  `grep`, `edit`, `apply_patch` et `code_graph` se réduisent à ce
  contrat (code_graph passe d'environ 150 à environ 90 mots), et le marqueur de plafond intelligent
  d'une lecture fenêtrée nomme la forme à fenêtres localisées ; une autre passe supprime
  la prose de paramètres qui répétait les règles ou des détails internes (`Skill`,
  `find`, `cwd`, `git`, `code_graph.mode`, `grep.path`/`text`,
  `include_noise`, l'aide-mémoire PowerShell et `timeout_ms` de shell) — la surface
  d'outils de Lead passe de 13,4 Ko à 12,7 Ko. Des exécutions GPT-5.6 de huit tâches avant
  et après restent à 8/8 avec la même enveloppe de cycles d'appels, de temps et de coût ;
  la seule régression trouvée en chemin (un cycle de sauvegarde pour les entrées en lecture seule et
  les relevés `git log` après la suppression de deux clauses de garde) est corrigée. La
  règle de sauvegarde indique désormais où va la copie — dans la même réponse que la première inspection,
  jamais dans un cycle à part — car « inside the first inspection
  call » faisait ouvrir à GPT-5.6 2,8 cycles de sauvegarde seule par exécution de huit tâches quand la
  première inspection était un appel `read` ou `git` ; avec la formulation corrigée, il
  n'en a ouvert aucun et a regroupé chaque sauvegarde avec cette inspection. Le rappel
  sériel ne traite plus un tableau dans un appel unique comme un lot : une
  revue Gemini 3.8 Flash enregistrée a exécuté quinze cycles d'un seul appel, en alternant des
  appels `git` d'une et de deux commandes, sans jamais le mériter parce que chaque cycle
  à argument tableau réinitialisait la série. La vérification de provenance se souvient aussi de six cycles
  au lieu de deux, de sorte qu'une liste de fichiers issue de `git diff --name-only` parcourue un élément
  par cycle ne fait plus passer chaque élément pour quelque chose que le diff précédent
  avait révélé. Deux autres rappels du runtime :
  `late_locating` (une recherche après une lecture qui n'en a rien tiré) et
  `located_sites` remettant une fenêtre par site localisé —
  lignes `(Lstart-end)` de code_graph comprises — réparties en plusieurs appels read
  au-delà de dix. Les fichiers de politique de route
  (`rules/routes/*.md`) déclarent aussi désormais un `turn-reminder:` d'une ligne (lu
  une fois dans le bloc `<system-reminder>` final du tour utilisateur, avant la première
  réponse du tour) et un `round-reminder:` d'une ligne à côté de leurs
  règles statiques ; la boucle d'agent résout ce dernier par fournisseur/modèle et il
  parvient au modèle après chaque tour d'outils — sous forme de message système limité au tour d'Anthropic
  (`clear_at: next_user_message`) sur `anthropic-oauth`, le
  motif que documente Anthropic pour Claude Fable 5.1, ou sous forme de
  `<system-reminder>` du runtime après les tours à appel unique ailleurs (`per_round`). Le
  rappel de Fable 5.1 passe d'une constante de fournisseur codée en dur aux
  fichiers de route ; les historiques enregistrés sous la phrase précédente la rejouent
  octet pour octet. Un seul fichier, `routes/common.md`, porte les rappels
  de regroupement de toutes les routes (un fichier sans restriction sert de base ; un fichier nommant
  `models:` ou `providers:` s'ajoute à cette ligne pour ses routes au lieu de
  la remplacer) —
  Gemini passe à un appel par tour une fois les résultats d'outils arrivés, Grok
  regroupe les appels mais n'utilisait jamais d'arguments tableau : ses schémas d'outils aplatis
  ne gardaient que la branche scalaire de chaque champ un-ou-plusieurs
  (`read.file_path`, `grep.pattern`, `git.command`, …). L'aplatissement de Grok
  conserve désormais la branche tableau de ces champs (une valeur voyage comme un
  tableau à un élément) et le dit dans la description du champ, de sorte que le contrat
  de regroupement tient aussi chez ce fournisseur. Les règles partagées gagnent une
  section `# Parallel Tool Calls` qui énonce clairement le contrat (des sessions
  Gemini 3.8 Flash enregistrées émettaient un appel par tour dans 105 tours sur 105 ;
  avec la section en place, une exécution sans interface a regroupé quatre fichiers et git dans
  une seule réponse). Les règles liées à un fournisseur ou un modèle se chargent depuis `rules/routes/*.md`
  via le frontmatter `providers:` / `models:` et s'affichent après les règles
  partagées dans BP1.
  `MIXDOG_ANTIGRAVITY_DUMP_DIR=<dir>` écrit chaque corps de requête Antigravity
  (contenus, outils, configuration ; jamais les en-têtes ni les jetons) pour inspecter le protocole,
  l'équivalent Gemini de `MIXDOG_OAI_WS_DUMP_DIR` ; `mixdog exec` transmet aussi
  `MIXDOG_XAI_CACHE_TRACE` et `MIXDOG_XAI_RESPONSES_CACHE_SCOPE`
  pour les sondes de cache xAI.
- Les requêtes xAI Responses n'envoient plus par défaut de `prompt_cache_key` par session
  (`MIXDOG_XAI_RESPONSES_CACHE_SCOPE` vaut désormais `none` par défaut, le corps littéral de Grok
  Build) : la clé de session scindait le cache du service en voies et
  mesurait deux tours à froid par exécution contre un seul, et aucune réutilisation de préfixe entre
  sessions. `session` et `prefix` restent sélectionnables.
  `MIXDOG_ANTIGRAVITY_FC_MODE=AUTO|ANY|VALIDATED` remplace le mode d'appel
  de fonctions d'Antigravity pour les essais A/B, et
  `benchmarks/terminal-bench-2.1/analysis/tool-batching-by-model.mjs` rapporte les taux
  d'appels multiples et d'arguments tableau par modèle à partir de `agent-trace.jsonl`.
- `mixdog exec` lie le compte OAuth sélectionné dans le pool de comptes de fournisseurs
  de l'hôte (l'identifiant que la connexion écrit aujourd'hui), avec repli sur le
  fichier d'identifiants hérité unique ; auparavant seul le fichier hérité ou un
  `*_CREDENTIALS_PATH` explicite était accepté, si bien que les hôtes à pool seul échouaient avec
  « credentials are unavailable ». `mixdog exec` ne reste également plus 2 à 4 minutes
  après sa réponse avant d'émettre `result` : la suppression de la racine vierge réessayait
  sous Windows pendant tout le budget rmSync (50 tentatives linéaires ≈ 128 s, deux fois quand
  le chemin du postmaster la relançait) alors que le handle SQLite du registre d'utilisation et le `pg.log` d'un
  démon mémoire en cours d'arrêt étaient encore ouverts. Le registre est fermé
  avant la suppression et exec passe un budget de 10 tentatives (≈5,5 s)
  (`cleanup({ rootRemovalRetries })`) ; une racine traînante est laissée au
  balayage périodique des orphelins au lieu de l'appelant.

## v0.9.169 - 2026-09-16

- Code Tidy : Installer télécharge désormais les moteurs principaux (Biome, ruff, shfmt,
  shellcheck, PSScriptAnalyzer) avec progression, et la carte intégrée liste
  chaque moteur avec sa version, son langage, sa source et sa taille ; les moteurs récupérés
  plus tard par un projet apparaissent dans la même liste. Les moteurs manquants au moment du nettoyage
  se téléchargent automatiquement par défaut (`tidy.downloads` respecte toujours `ask` et
  `never`). PSScriptAnalyzer est un téléchargement géré, vérifié par sha256, depuis la
  PowerShell Gallery au lieu d'un module réservé à l'hôte, et C# obtient un vrai
  exécuteur dotnet-format. Correctifs : les en-têtes de diff et les chemins `\\?\` de rustfmt 1.9 sont
  analysés, les gros rapports Biome ne s'effondrent plus à zéro constat quand la
  sortie est fragmentée, la corrigibilité est classée via `biome explain`, et
  la règle des commentaires d'historique ne supprime que les commentaires entièrement historiques
  et ne dépasse jamais le commentaire (elle pouvait supprimer l'instruction suivante).
- Les lignes de la barre latérale partagent une étiquette d'état à côté du titre pour les éléments intégrés,
  plugins, compétences, serveurs MCP, planifications, webhooks et agents : rien quand
  c'est activé, sinon `Not used`, `Not installed`, `Installing… N%`, `Failed`
  ou `Not connected`. Les agents désactivés conservent leur ligne de modèle.
- FastDirect refuse de réempaqueter ou d'installer un `app.asar` dont la fermeture des
  dépendances de production est incomplète et se rabat sur une compilation complète, de sorte qu'un
  programme de mise à jour défectueux (`Cannot find module 'graceful-fs'`) n'est plus hérité
  par chaque mise à jour incrémentielle.
- Les workers d'agents récupérés ne sont plus ressuscités par les analyses de sessions
  ni par la liste d'agents du bureau ; les sessions terminées réenregistrées conservent
  leur véritable heure de fin, de sorte que les baux expirent au lieu de redémarrer chaque heure.
- Les modes d'orchestration `none`, `focused`, `balanced` et `swarm` remplacent le
  workflow Solo et se choisissent par session ; les réglages sont localisés.
- Bureau : les liens de chemins locaux dans le Markdown s'ouvrent dans l'éditeur, et l'éditeur
  ouvre des fichiers hors du projet.
- Browser Use sérialise les instantanés par page et renforce les chemins de stabilisation et
  de capture.
- Computer Use : un moteur de rendu d'overlay gelé est retiré et remplacé, l'état de
  récupération de la saisie survit au changement, et les fixtures d'overlay ne se terminent plus
  prématurément sur une machine à écran unique.
- Shell : les hôtes PowerShell ne bloquent plus d'office `grep`, `sed` et `awk` lors de la
  vérification préalable ; la description de l'outil oriente plutôt vers les outils dédiés. Les règles,
  compétences, le README et le nouveau `docs/context-efficiency.md` sont mis à jour.
- Le dépôt est formaté avec Biome 2.5.13 (`biome.json` fige le style
  existant), rustfmt, dotnet-format et PSScriptAnalyzer ; les imports inutilisés,
  helpers morts et exports utilisés seulement dans leur fichier sont supprimés.

## v0.9.168 - 2026-09-16

- La fermeture d'une session Computer Use envoie toujours sa propre demande de libération. La libération
  spéculative du minuteur d'inactivité était auparavant héritée tant qu'elle était en cours, si bien qu'une libération
  anticipée refusée pouvait laisser les revendications de worker et de fenêtre de la session qui se ferme
  bloquées jusqu'au redémarrage de l'application.

- Overlay de Computer Use : deux contrôles, Arrêter et Reprendre. Le bouton pause a
  disparu (toucher le bureau rend déjà la main à l'utilisateur) ; la pastille
  indique désormais pourquoi un contrôle est indisponible ou pourquoi une requête a échoué au lieu de
  réagir silencieusement. Arrêter récupère un échec de nettoyage verrouillé une fois que chaque worker de
  saisie s'est terminé, de sorte que l'hôte n'a plus besoin d'un redémarrage de l'application, et la
  confirmation de sortie du worker attend jusqu'à 5 secondes au lieu de 1.
- Computer Use capture une fenêtre à partir de sa propre surface rendue plutôt qu'en
  copiant le bureau, avec un budget de capture borné ; une libération de ressource non confirmée
  retire ce worker. Le clavier et la saisie en arrière-plan sont vérifiés
  avant tout envoi de saisie, de sorte qu'une voie non prise en charge ne fait rien. Une nouvelle
  commande attend que la libération de la session précédente soit confirmée. Arrêter attend aussi
  l'annulation du tour de l'agent, indépendamment du nettoyage natif de la saisie.
- Les attentes de Browser Use respectent l'annulation et refusent de mélanger une URL avec du texte d'un
  document ultérieur ; une restauration échouée de capture d'écran pleine page est terminale. Les sélecteurs
  CSS conservent les espaces internes, refusent les ensembles de correspondances surdimensionnés, et
  adressent chaque correspondance de façon unique. Les téléchargements simultanés partagent un seul total
  d'octets par session ; les invites d'approbation décrivent les actions et adresses, jamais les valeurs de formulaire.
- Code Tidy est un élément intégré installable, comme Office : Réglages → Intégré
  l'installe et l'active, et la compétence `code-tidy` pilote l'outil `tidy`.
  L'analyse détecte les langages d'un projet et résout chaque formateur ou linter
  à partir de la configuration du projet, puis des binaires locaux au projet, du PATH, ou d'un
  téléchargement géré vérifié par sha256 (ask, auto ou never). Il exécute Biome, ruff, clang-format,
  shfmt, shellcheck, StyLua, gofumpt, dprint, Air et Mago, ainsi que rustfmt,
  gofmt et PSScriptAnalyzer de la chaîne d'outils, et applique des packs structurels
  (suppression des commentaires d'historique, `debugger`, catch vide, marqueurs TODO) sur 31
  langages. `fix` est un essai à blanc sauf si apply est défini, et les écritures passent par le
  même pipeline que les autres modifications. Les licences des moteurs sont livrées avec l'outil.
- Les appelants et appelés de `code_graph` proviennent de sites d'appel analysés, et non d'une recherche
  textuelle ; les références en forme d'appel utilisent aussi ces sites. Un ancien binaire de graphe
  qui ne peut pas les émettre échoue avec un remède de reconstruction au lieu d'une réponse
  vide. Les lignes de plan utilisent un seul vocabulaire de types, marquent les exports, affichent les
  signatures et imbriquent les membres sous leur parent. `find_symbol` préfère un
  fichier d'implémentation à un `.d.ts` compagnon et signale quand la
  déclaration se trouve hors des fichiers demandés. Les jetons d'identifiants proviennent de
  l'arbre d'analyse, de sorte qu'un nom qui n'apparaît que dans un commentaire ne compte plus
  comme une référence. Solidity, Haskell et HCL rejoignent l'ensemble d'extraction avec
  des arêtes d'import (24 langages d'extraction, 31 analysés). Les données de sites d'appel vivent dans
  un cache annexe, de sorte que le cache principal du graphe garde la même taille.
- Le binaire de graphe natif embarque tree-sitter 0.27 et ast-grep 0.45.3, ajoute les modes
  `--scan`, `--langs` et `--outline`, et extrait les symboles, imports
  et jetons d'identifiants à partir de règles YAML.
- Le plan de repli sur le graphe de l'éditeur de bureau analyse les nouvelles lignes de symboles en
  un plan imbriqué avec des icônes de type.
- Les questions de structure (exports, signatures, membres, appelants, importateurs) vont
  à `code_graph` avant `read` ou `grep` ; la formulation du parallélisme dans le workflow des outils
  est une règle unique.
- La maintenance de la mémoire ne promeut plus les résumés de conversation en instructions
  permanentes : il n'y a pas de troisième cycle. Le cycle 2 examine l'historique de recherche pour y trouver
  des doublons et la filiation sans réécrire les résumés. La mémoire permanente reste
  organisée par l'utilisateur via `memory` ; `recall` cherche par défaut dans tout l'historique,
  y compris les lignes précédemment archivées.
- L'utilisation d'Antigravity Gemini affiche les fenêtres partagées de 5 heures et hebdomadaires issues du
  résumé de quota du compte, et non des compteurs de catalogue par modèle, et les requêtes utilisent
  le canal quotidien sans basculement automatique d'hôte.
- Le volet Agents ne déploie que les lignes que vous ouvrez, affiche un nombre de descendants sur
  le lead, et indique « Waiting for agents » tant que des descendants travaillent encore
  au lieu de traiter le parent comme inactif ou terminé.
- La zone de saisie propose une petite palette de commandes slash pour les commandes fréquentes
  (`/new`, `/model`, `/compact`, `/context`, `/goal`, `/inherit`, `/fast`) ;
  le registre complet s'exécute toujours quand on le tape directement.
- Les mentions de fichiers dans la conversation restent du texte brut jusqu'à ce que le chemin soit confirmé dans
  le Projet propriétaire ; les dossiers et documents s'ouvrent toujours dans le système, et les ouvertures
  dans l'éditeur transmettent un jeton d'accès.
- Le tableau d'utilisation de la barre latérale aligne libellés de fournisseurs, jauges, pourcentages et
  heures de réinitialisation sur une seule grille ; le catalogue de modèles garde sept récents.
- Une nouvelle session attend que les enregistrements de réglages en attente se terminent, et les outils MCP
  qui ont quitté le catalogue courant ne sont pas appelés en cours de tour.

## v0.9.167 - 2026-09-15

- Le démarrage de session indique quels outils shell courants sont présents (« Shell tools
  at startup »), mesurés dans le shell de connexion sous POSIX et dans le PATH du processus
  sous Windows, de sorte qu'un modèle ne devine plus `python` contre `python3` ni n'appelle
  `file` là où il est absent ; une réponse inconnue n'affiche rien.
- `read` n'affiche qu'une fois les fenêtres qui se chevauchent d'un même fichier, ne signale plus les
  plages de modification non lues comme déjà livrées, et n'hérite jamais d'une marque
  périmée « corps entier livré » après qu'un fichier a changé ; les lectures de tableaux respectent leur
  option sans fragment et la description énonce les vrais plafonds de sortie.
- `git` exécute les commandes chaînées par `&&` comme un tableau ordonné (jusqu'à 10) au lieu de
  les rejeter, et reconnaît les dépôts nus.
- Le cache de lecture de session respecte la liste d'outils autorisés, détecte les changements de `ctime` seul,
  ne stocke jamais un corps capturé avant un changement en cours de lecture, sépare les indices de décalage
  publics et hérités, et couvre les lectures publiques de tableaux.
- Les tableaux de `web_search` signalent comme erreurs les échecs partiels et totaux.
- Les règles et descriptions d'outils intégrés sont plus courtes pour le même comportement : la
  description de `shell` porte la table commande→outil et interdit les noms d'outils comme
  commandes shell ; les conseils sur `timeout_ms` couvrent les vérifications jetables ; les conseils de Lead
  qui ne s'appliquent qu'avec l'outil `agent` sont omis des workflows sans délégation ;
  les règles demandent toute action indépendante que les preuves actuelles
  exigent en une seule réponse, des corrections directement à partir de preuves décisives, un
  échantillon avant la logique d'analyse, et des tranches bornées pour les données volumineuses ou binaires.
- Runtime de bureau synchronisé avec les travaux actuels sur les bancs d'essai du navigateur et de l'ordinateur, et
  tests de contrat des outils renforcés en conséquence.

## v0.9.166 - 2026-09-14

- Studio reconnaît le compte ChatGPT sélectionné après la connexion au fournisseur et les
  changements de compte, en utilisant le même chemin d'identifiants que le chat sans se
  rabattre sur les identifiants d'un autre compte.

## v0.9.165 - 2026-09-14

- Le dock Contrôle de source garde sa fenêtre de lignes liée à la liste en direct : un
  dock reconstruit (changement d'onglet, de la surface de premier lancement à la liste) ne défile plus vers
  des lignes vides.
- Les ressources de version macOS sont téléversées par le script de suppression puis nouvelle tentative sur les deux
  architectures, de sorte qu'une exécution de reprise n'échoue plus sur une ressource qui existe déjà
  sur le brouillon masqué.
- Porte de publication : chaque voie passe au vert sur les runners hébergés. Linux installe
  NanumGothic pour les PDF en hangul et le LibreOffice actuel pour les relectures
  rendues ; la vérification du curseur Windows fige sa préférence de mouvement ; les attentes des tests
  suivent les contrats livrés.

## v0.9.164 - 2026-09-14

- Compactage des règles partagées et de Lead et des descriptions d'outils intégrés pour
  le même comportement en moins de jetons ; la description de `shell` ne garde que son rôle,
  la frontière avec les outils dédiés fichiers/recherche/Git, et le contrat des tâches
  d'arrière-plan.
- Les exécutions sans interface (`mixdog exec`) indiquent qu'aucun utilisateur n'intervient en cours d'exécution : la
  demande est traitée comme approuvée et menée à terme avant de faire un rapport,
  au lieu de s'arrêter pour poser une question à laquelle personne ne peut répondre.
- `apply_patch` saisi dans le shell n'est plus redirigé vers le moteur de
  patch ; le modèle appelle directement `apply_patch`/`edit`.
- Un Objectif arrêté se retire comme un objectif terminé : la prochaine invite de l'utilisateur
  l'archive, et la confirmation d'un arrêt l'archive immédiatement.
- Les statistiques d'utilisation attribuent les jetons et coûts mesurés par requête dans le registre,
  et l'explorateur d'utilisation du bureau affiche la ventilation qui en résulte.
- Correctifs du protocole du fournisseur Cursor.

## v0.9.163 - 2026-09-10

- Amélioration de la localisation de l'interface, de la sélection de la langue au démarrage, des menus natifs et
  du formatage traduit ; l'amorçage de la langue web reste à jour d'une mise à jour à l'autre.
- Renforcement de la propriété de la saisie de Computer Use et des vérifications en observation seule, confirmation des
  cibles de texte Electron avant la saisie, et amélioration de la gestion du curseur et des sessions.
- Amélioration de la recherche de fichiers native et des lectures par plage, et les calculs en cours
  invalidés ou annulés ne repeuplent plus le cache de résultats.
- Inclusion des bancs d'essai de recherche, de la couverture de non-régression, des audits de localisation et
  des livrables générés de projet et de documents.

## v0.9.162 - 2026-09-09

- La boîte de dialogue Fixer un objectif s'ouvre centrée dans le volet dont la zone de saisie l'a déclenchée,
  en n'assombrissant que ce volet ; les volets voisins restent visibles et utilisables et la barre
  de titre n'est plus assombrie. En dehors d'un volet, elle se rabat sur la couche de la fenêtre.
- Un volet actif ne recouvre plus la poignée de séparation sur son propre bord : un volet de navigateur
  (ou tout volet actif) peut de nouveau être redimensionné depuis sa limite gauche/haute.
- Web fetch signale une étape qui expire à l'échéance totale comme
  `FETCH_TIMEOUT` au lieu de `STAGE_TIMEOUT`.
- Computer Use utilise par défaut la livraison en arrière-plan pour les saisies sémantiques prises en charge ;
  `foreground_unavailable` demande désormais à l'utilisateur d'activer la fenêtre cible
  au lieu de décrire un échec de verrou d'avant-plan.
- L'exécution de publication de la v0.9.162 s'est arrêtée à la porte de test et n'a rien livré ; ses
  notes ci-dessous sont livrées par cette version.

- Mixdog est désormais sous licence Apache-2.0 au lieu de MIT. Les composants tiers
  conservent leurs licences et mentions d'attribution existantes.

- Browser Use et Computer Use demandent une fois par session avant leur premier appel
  en direct. Le premier appel `browser`/`browser_devtools` ou `computer` d'un modèle
  dans une session passe par l'invite d'approbation d'outil avec l'action qu'il veut
  effectuer ; l'autoriser couvre le reste de la session, le refuser renvoie la
  raison au modèle avec l'instruction de ne pas réessayer, et un redémarrage redemande.
  Les sessions sans interface d'approbation (sans interface, appartenant à un agent) ne sont pas soumises à cette porte.
  `setup set_first_use_approval name:browser|computer enabled:false` la désactive
  par capacité, et `MIXDOG_BRIDGE_FIRST_USE_APPROVAL` la remplace par
  processus.

- Browser Use fusionne deux gestes avec ceux qui les entourent. Une case à cocher ou un bouton radio se règle par `fill` avec `checked` au lieu de `text` — pour un seul contrôle,
  un élément de `fields` ou une étape de `sequence` — de sorte que l'action `check` distincte a
  disparu ; et `forward` a disparu, puisque l'instantané précédent montrait déjà
  l'URL vers laquelle faire `navigate` tandis que `back` reste un geste. `locate` et `extract`
  restent : le premier est une recherche visuelle (pixels) sans équivalent sémantique, le
  second lit des lignes à travers des cadres et des racines shadow ouvertes qu'`evaluate`
  ne peut pas atteindre.

- `capture` de Computer Use abandonne ses réglages `quality`, `maxWidth` et `max_ocr_words` :
  les valeurs par défaut ajustées de l'hôte s'appliquent (qualité JPEG, largeur de réduction et
  plafond de mots OCR que le budget d'éléments borne déjà), et un détail illisible est un
  `zoom` plutôt qu'un réencodage. Les filtres d'éléments (`query`, `role`,
  `visible_only`, `include_noninteractive`, `continuation`) et la géométrie de déplacement de `window`
  disent désormais ce qu'ils font au lieu de rester dans le schéma sans explication.

- Browser Use et Computer Use énoncent leur échelon dans l'échelle des outils là où le
  modèle décide. La description de `browser` s'ouvre sur « last resort: prefer
  web_fetch, an MCP tool, or a CLI in shell », `computer` sur « last resort
  after an MCP tool, shell/CLI, and Browser Use; never a stand-in for a page
  action browser refused », et les règles partagées et les deux compétences portent la même
  échelle, de sorte qu'un service doté d'une API ou d'une CLI est atteint par celle-ci au lieu de
  passer par un écran. Aucune description n'a grossi : l'échelle a remplacé une formulation que les compétences
  possédaient déjà.

- Browser Use devient deux outils. `browser` conserve le travail quotidien sur les pages — navigate,
  snapshot, read, click, fill, formulaires, boîtes de dialogue, onglets, téléchargements, lectures
  de console et de réseau — tandis que les contrôles développeur `emulate`, `cookies`,
  `storage`, `intercept`, `init_script` et `performance` passent à l'outil différé
  `browser_devtools`, qui pilote les mêmes pages et connexions et
  charge son schéma lors de son premier appel. Le schéma quotidien abandonne les 33
  champs que seules ces actions utilisaient (attributs de cookies, géolocalisation, bridage du CPU,
  corps d'interception, options de trace), les notes de champs de chaque outil ne nomment
  que ses propres actions, et un appel qui atteint le mauvais outil est refusé
  avec l'outil à appeler. L'hôte, son registre d'actions, sa politique d'approbation et
  le banc d'intégration conservent le contrat d'actions partagé unique.

- Les schémas d'outils intégrés n'énoncent que des contrats. Les descriptions et notes de champs des outils `office`, `computer`,
  `media` et `setup` abandonnent les phrases de méthode et de politique
  que leurs compétences possèdent déjà — regroupement, quand faire un instantané ou
  `describe`, corriger un audit dans le même tour, réutilisation de `design.content`, gestion
  des macros, ne pas réorganiser, le contenu de l'écran n'autorisant jamais une action,
  interrogation vidéo, la procédure d'approbation de suppression — ce qui retire environ 2,2 Ko
  (office −878 o, computer −492 o, media −432 o, setup −424 o) de la surface d'outils
  envoyée à chaque tour. Les compétences pptx, xlsx et pdf portent désormais les
  règles qui ne vivaient que dans le schéma (un lot d'opérations connues,
  `describe` seulement pour un champ inconnu, contenu de document non fiable),
  et la compétence computer-use énonce le contrat d'appel une fois au lieu de répéter chaque
  phrase du schéma.

- Browser Use nécessite moins d'appels par tâche. `click`, `fill`, `type`, `select`,
  `hover`, `upload` et `scroll` — ainsi que chaque élément de `fill.fields` et chaque étape de
  `sequence` — acceptent une `target` sans instantané (`{role, name}`, `{name}`
  ou `{selector}`) au lieu d'une `ref` : l'hôte observe lui-même la page,
  n'agit que sur exactement une correspondance (plusieurs correspondances de sous-chaîne se résolvent vers
  l'unique correspondance exacte), et une cible ambiguë échoue en listant les candidats et
  leurs nouvelles refs. `query` sur `snapshot`, `read` et `wait` fait correspondre
  des mots-clés séparés par des espaces avec OU (les correspondances de tous les mots-clés sont classées en premier)
  et accepte les expressions régulières `/pattern/i`, et un filtre qui ne correspond à rien indique
  combien d'éléments ou de caractères il filtrait. Les contrôles transparents ou avec
  pointer-events:none ne sont plus refusés d'emblée : une case à cocher masquée est cliquée via son libellé,
  et la protection de cible de saisie accepte l'activation du libellé.
  `fill` sur un éditeur `contenteditable` remplace le contenu comme une saisie après un tout-sélectionner
  au lieu d'écraser son DOM.
  Les réponses indiquent « No observable change » quand un geste a laissé le document, l'URL
  et les valeurs des contrôles intacts, `brief:true` ne liste que les éléments nouveaux
  ou modifiés depuis la précédente observation, les erreurs de console ne sont signalées qu'une fois
  quand elles sont nouvelles, et une postcondition déjà satisfaite est un avertissement et non une
  erreur. Les instantanés marquent les champs de fichier avec `file-input`, `accept=…` et
  `multiple` ; les captures d'écran pleine page ancrent les éléments fixes et collants dans le flux
  pour la capture ; et les cookies de session sont stockés chiffrés avec le trousseau
  du système et restaurés au lancement afin que les connexions survivent à un redémarrage de l'application.

- L'habillage au-dessus de la saisie du prompt — capsule Objectif, progression du runtime, approbation
  d'outil, barre de contexte du brouillon et emplacement de revue de tour — vit désormais dans un seul
  `ComposerDock`, et la transcription ne tressaute plus quand cet habillage se résout :
  l'emplacement de revue reste réservé tant que la première lecture faisant autorité du worker d'une portée
  est en cours, de sorte qu'un diff arrivant après l'affichage de la transcription occupe la
  géométrie existante au lieu de redimensionner de nouveau la fenêtre d'affichage. L'espace libéré
  n'est jamais retenu par un minuteur. L'hôte de bureau cesse aussi de relire toute une
  session après chaque invite acceptée (la récupération « missing baseline » du journal du
  démon) : une trame de réponse ou de voie qui répète la révision que la
  projection détient déjà est un état appliqué, pas une base croisée. Les basculements de montage/démontage
  de la capsule Objectif sont attribuables sous `MIXDOG_DESKTOP_PERF=1`.

- Une capsule Objectif n'apparaît plus et ne disparaît plus d'elle-même. Deux chemins de publication
  produisaient le clignotement : la pulsation de route de 2 s lisait l'enregistrement brut de l'Objectif alors
  que l'archive d'entrée utilisateur d'un Objectif terminé était encore en cours d'écriture, de sorte que la
  capsule retirée revenait pendant une image ; et sous Windows une lecture de l'Objectif tombant dans le
  remplacement atomique du fichier (`EPERM`/`EACCES`/`EBUSY`, ou l'écriture en cours du runtime
  lui-même) apparaissait comme « aucun Objectif » pour cette image. Les publications de route
  lisent désormais l'Objectif à travers le masque d'archive de poursuite d'objectif,
  et le stockage des Objectifs répond à ces lectures à partir du dernier enregistrement validé.

- Browser Use ne s'arrête plus pour demander une approbation : la boîte de dialogue « Autoriser une fois » du bureau
  qui protégeait `upload` et `clear` du cookie/localStorage partagé a disparu, le
  champ `confirm` quitte le contrat de l'outil browser, et la compétence browser-use
  abandonne ses règles de feu vert dans la conversation. `MIXDOG_BROWSER_CONFIRM_ACTIONS`
  et `MIXDOG_BROWSER_DENY_ACTIONS` restent le seul moyen de confirmer ou de refuser
  des actions nommées.

- La colonne de lecture des volets — zone de saisie, transcription et dock Studio — n'attend
  plus qu'un volet de 1536 px s'élargisse : à partir de 768 px elle tient 800 px jusqu'à ce
  que le volet dépasse 1000 px, puis suit 80 % du volet jusqu'au plafond de 1000 px
  à 1250 px, de sorte que les fenêtres 1536/1680 et 1920 avec un panneau latéral ouvert
  ne restent plus bloquées à 800 px, et un séparateur franchissant le palier ne fait plus sauter
  la colonne de 200 px.

- Le panneau Sessions s'ouvre sur deux lignes de lancement fixes, `New task` et
  `New Studio`, épinglées au-dessus de la liste des sessions. Studio quitte donc la barre
  d'activité : son entrée de barre réservée au lanceur et les exceptions de lanceur dans la
  disposition de la vue latérale, le dock des volets et les bascules de dock sont retirées, et une disposition
  de barre enregistrée abandonne l'identifiant `studio` au chargement.

- La destination Workflows de la barre d'activité est intégrée au panneau Projets : une
  barre d'outils `Project | Workflow` — le sélecteur de sections du panneau Extensions, désormais
  partagé comme un seul composant `SidebarSectionToolbar` — bascule entre la liste
  des projets et les packs de workflows, agents par défaut et définitions d'agents ;
  le `+` de l'en-tête suit l'onglet Projet ; `/workflow` et `/websearch` ouvrent l'onglet
  Workflow ; et une disposition de barre enregistrée abandonne la vue `workflows` retirée
  au chargement.

- Le kit de la compétence pptx gagne un vocabulaire de conception à la manière des systèmes de conception
  à jetons : `palette()` dérive trois intensités de trait (`lineSubtle`,
  `line`, `lineStrong`) et quatre couleurs d'état (`T.state.positive | warning |
  critical | informative`, chacune en `solid` / `weak` / `text`, au contraste
  garanti et maintenues sous la bande saturée du relecteur afin qu'une colonne de verdict
  ne déclenche jamais `accent_hue_overuse`) ; chaque distance repose sur une seule échelle d'espacement
  (`SPACE`) nommée par relation (`GAP.bind` / `within` / `between`, `GUTTER`,
  `PAD`, `M`) ; chaque rôle de texte porte un interligne fixe ; les supports répétés
  (badge, encart, série de chevrons, stat, tableau) lisent leur anatomie dans `SPEC`
  avec des variantes de `tone`, un pas d'échelle de `stat` et un assistant `statBand()` ; les icônes
  correspondent à quatre bandes de taille ; et un nouveau `references/writing.md` fixe les règles de
  phrase, de registre, de nombre, de date, de montant, d'unité et de marge de traduction, avec des liens
  depuis les compétences docx et xlsx. Chaque support de spécification signe sa forme, et le
  reçu de composition relit les signatures (`slides[].specs`,
  `deck.specs` : nombre, diapositives, variantes, anatomies) de sorte qu'un support dont la taille
  de texte ou la police a dérivé entre les diapositives apparaît comme une seconde anatomie.

- Les jetons de conception Office dérivent les mêmes quatre couleurs d'état (`positive`,
  `warning`, `critical`, `informative`, chacune avec un champ `Weak` et un palier
  `Text`, au contraste vérifié par rapport au canevas, au panneau clair et au champ) ;
  les portes de décision docx et xlsx dessinent Release et Stop sur les états positif
  et critique au lieu d'une teinte littérale et du second accent, et le `calloutTone` d'une section
  `compose_document` place son encart sur un état.
  La zone d'impression d'un tableau de bord `compose_sheet` suit désormais le panneau de décision,
  de sorte qu'une porte Stop dans une colonne au-delà du canevas n'est plus coupée de
  la page rendue et exportée.

## v0.9.161 - 2026-09-06

- Les audits Office mesurent Arial, Helvetica, Times New Roman, Courier New,
  Calibri, Cambria et Georgia dans leurs polices ouvertes à métriques compatibles
  (Liberation, Arimo/Tinos/Cousine, Carlito, Caladea, Gelasio) partout où
  l'originale n'est pas installée, au lieu de signaler la police indisponible
  et d'approximer l'ajustement — une machine Linux dotée des polices Liberation
  audite désormais une présentation comme le fait Windows. Le paquet racine gagne les voies
  `test:slow` et `test:live`, et les voies de runtime de la CI installent les polices Liberation.

- Les commits du Contrôle de source prennent un résumé saisi à la main plus une description
  facultative : les préréglages de messages de commit, les vérifications de format, l'autocomplétion et
  la génération par IA quittent la carte Git et GitHub et le formulaire de commit, et les
  préférences héritées `desktop.git` ne sont ni lues ni écrites.

- Computer Use abandonne l'éditeur d'autorisation côté réglages (verrou de fenêtre et
  d'action, expiration) : il reste sans restriction par défaut avec les garde-fous
  permanents — protections de saisie, gestion de l'élévation, reprise en main par l'utilisateur, protections
  d'environnement — et un fichier d'autorisation enregistré ne peut plus expirer en
  verrouillage. La restriction des autorisations au sein du processus subsiste pour un hôte intégrateur via
  `MIXDOG_COMPUTER_POLICY_FILE` et `host.updateAuthorization`, rien n'est
  persisté, et l'export des diagnostics d'échec reste. L'outil gagne
  `wait_for_user` : lorsque l'utilisateur prend la main, le modèle attend un intervalle
  borné et capture ensuite un état frais au lieu de deviner
  des autorisations.

- Chaque carte d'Extensions et d'Intégré ouvre la même boîte de dialogue de détail — plaque
  d'identité et titre, sections au même rythme, pied de dialogue présentant une hiérarchie d'actions avec
  l'action destructrice rangée à gauche, un seul style de bouton d'action — et les boîtes de dialogue
  d'ajout/modification de Projets la rejoignent. La carte Git et GitHub porte le compte GitHub
  (connexion gh par code d'appareil) ; la carte Local Provider
  liste les modèles installés avec taille, contexte et état d'exécution, une section Chargement du modèle
  pour le déchargement en cas d'inactivité, et des informations en direct (build du runtime, GPU,
  mémoire libre, serveur), tandis que la réparation et la vérification restent pilotées par le chat
  via la compétence local-provider. Les informations de statut/plateforme quittent les boîtes de dialogue
  parce que le contrôle d'en-tête et le badge de liste les indiquent déjà. Les
  feuilles de style des extensions sont scindées en `extension-list.css`,
  `extension-dialog.css`, `extension-editors.css` et `rail-controls.css`.

- Objectif : reprendre un Objectif en pause et démarrer sa tâche approuvée forment une seule
  écriture durable — `resume` accepte des mises à jour et ajouts de tâches, marquer une tâche
  `in_progress` reprend l'Objectif, et la simple tenue de registre n'accorde jamais
  l'approbation. L'état d'un Objectif en pause parvient au modèle lorsque la requête est
  préparée, après l'hydratation, au lieu d'un rappel ponctuel sur la réponse de l'utilisateur,
  de sorte qu'aucun tour ne peut perdre le fait qu'un Objectif attend.

- Les téléphones synchronisent leurs vues à la reconnexion : après la poignée de main sécurisée, le
  navigateur demande au bureau une base cohérente unique de ses sessions ouvertes
  (instantané, liste des sessions, pool d'agents, états des sessions) et les publications en direct
  sont retenues jusqu'à son arrivée, de sorte qu'un téléphone reconnecté n'affiche plus une
  transcription périmée et ne manque plus la fin d'un tour. La transcription remise aux téléphones
  omet le matériel de relecture du fournisseur, dans les deltas comme dans les bases.

- La création de nouvelle tâche survit à une connexion distante interrompue : chaque requête
  porte un reçu durable, de sorte qu'une nouvelle tentative après un délai dépassé ou une reconnexion aboutit à
  la même session réservée au lieu de créer un doublon, et l'observateur du
  magasin de projets se rétablit de lui-même et réconcilie le catalogue pendant son indisponibilité.

- Les conversations et les barres d'onglets s'affichent sans saut : une transcription visitée
  s'affiche une fois que ses lignes visibles et son décalage de fin concordent d'une image à l'autre (borné par
  une seconde, de sorte que le streaming ou une police lente ne la masque jamais), et une barre d'onglets
  décide du débordement d'après la disposition de destination plutôt que d'après un onglet à moitié agrandi.

- Les actions du catalogue Local Provider (`searchLocalProviderModels`,
  `inspectHuggingFaceModel`, `registerHuggingFaceModel`) existent sur la surface
  de session sur laquelle le démon les résout, de sorte qu'un appel setup acheminé via le
  bureau n'échoue plus comme une action de session indisponible.

- Les catalogues de langues de l'interface de bureau sont de nouveau synchronisés avec le moteur de rendu : les chaînes
  que les vues de contrôle de source et les commandes slash lisent via `t()` manquaient
  dans tous les catalogues (l'onglet affichait « History » en coréen), les phrases coréennes de l'ancien
  pack de traduction retiré sont migrées dans `ko.json` afin que les libellés dynamiques (« Ln 42 », « Callers of … ») soient de nouveau traduits,
  et les chaînes des menus et boîtes de dialogue natifs sont générées à partir des mêmes catalogues. Le coréen est
  complet ; les dix autres langues se rabattent sur l'anglais pour les phrases plus
  récentes jusqu'à ce qu'elles soient traduites.

- La compilation de l'importateur de navigateur remplace une extraction amont à moitié écrite sous TEMP
  au lieu d'échouer dessus. Banc de test : les suites du moteur de rendu peuvent importer
  des modules qui tirent une feuille de style de fonctionnalité (un import `.css` se résout en un
  module vide sous Node), la vérification d'import du démon sur artefact compilé s'exécute dans la
  voie live après une compilation, et les fixtures de chemin du magasin de réglages se résolvent dans la
  grammaire de chemins propre à l'hôte.

- La compétence et le runtime pdf adoptent la discipline d'inspection d'abord des compétences PDF
  de référence. Lecture : un instantané signale `encrypted` et
  `passwordRequired` au lieu de l'erreur propre de pdf-lib, `open`/`snapshot` avec
  `password` lisent le texte d'un fichier verrouillé pour cet appel sans conserver
  le mot de passe, toute modification d'un fichier chiffré renvoie vers `secure` → decrypt,
  les pages portent leur taille et leur rotation, les signets reviennent sous `outline`
  avec la page que chacun ouvre, et l'extraction de texte (instantanés Office, pièces jointes du chat,
  outil read) conserve les fins de ligne sous forme de sauts de ligne afin que les paragraphes et les lignes de tableau
  survivent. Formulaires : les champs exposent le type
  `text|checkbox|radio|dropdown|optionlist`, `options`, `readOnly` et
  `multiline` dont un remplissage a besoin ; `fill_form` nomme un champ ou une option inconnu
  avec ce qui existe et signale `filled` ; `add_form_field` et
  `create` acceptent `optionlist`, `required`, `readOnly`, `maxLength` et
  `fontSize` ; le contrôle signale une case trop petite pour être utilisée (`formIssues` à la création,
  `field_too_small` dans `issues`) ; `preview_fields` écrit une copie avec chaque
  champ et toute case proposée encadrés et nommés, afin qu'un rendu montre le placement
  avant un remplissage ; une liste déroulante ou une liste avec des options coréennes
  n'échoue plus à la création parce que le widget est peint avec la police embarquée
  dès le départ ; et un champ multiligne prend par défaut 11 pt au lieu de la
  taille automatique de pdf-lib, qui dessinait la première ligne énorme et omettait le reste.
  Polices : `create`, `add_text`, `watermark`, `fill_form` et l'OCR embarquent
  d'eux-mêmes une police Unicode installée quand le texte est coréen, CJK,
  cyrillique ou grec (`pdf-fonts.mjs` ; `fontPath` choisit toujours ; `detect`
  nomme la police comme `portable.pdfUnicodeFont`). Écriture : `create` coupe
  la prose sans espaces par caractère, respecte `\n`, coupe les cellules de tableau et agrandit
  les lignes, répète l'en-tête après un saut de page, numérote les sorties de plusieurs pages,
  et accepte `columnWidths`, le `level` des titres, l'`align` des images, `orientation`,
  `footer` et davantage de formats de page. Modification : `merge_pdf` accepte `sources:[path | { path,
  pages, title }]`, `index` et `bookmarks:true` ; `add_bookmark` écrit une
  entrée de plan ; `extract_pages` écrit vers `output` et `split_pages` un
  fichier numéroté par page ou par `every` pages sans toucher au document de session ;
  `extract_attachment` effectue un aller-retour des fichiers embarqués ; `rotate_pages`
  s'ajoute à la rotation courante ; `delete_pages` conserve une page ; `compress`
  signale `bytesBefore`/`bytesAfter` ; `add_text` accepte `align:'center'|'right'`
  et numérote un fichier existant via `{page}`/`{pages}` ; `highlight` marque
  chaque correspondance de `find` (ou une case ; `wholeWord`, `regex` et `first` la restreignent)
  avec une marque en fusion multiplicative qui laisse le texte lisible ; `add_link`
  pose un lien invisible sur une correspondance qui ouvre une URL ou une autre page,
  ou avec `urls:true` rend chaque adresse http(s) du texte cliquable d'elle-même ;
  `stamp_image` tient dans les marges sauf dimensionnement explicite ;
  `issues` ne signale plus deux fois une page numérisée et nomme le contenu actif
  (`active_content` : JavaScript, Launch, actions à l'ouverture, liens vers des fichiers ou
  d'autres schémas non web) sans le suivre. Analyse : `pdf-layout` avec
  `query` ne renvoie que les correspondances avec leurs cases ; ses zones de texte suivent
  la ligne sur les pages pivotées et pour le texte en diagonale, et cet outil ainsi que l'instantané signalent
  `origin` quand une boîte de page ne commence pas en 0,0. Les marques de `find` inversent la
  transformation d'affichage pour gérer à la fois les décalages d'origine et les rotations de page de 90/180/270 degrés
  sans réorienter le document ; `first:true` préserve l'ordre des lignes du document
  à chaque rotation. La mise en page liste les liens de
  chaque page (`url` ou la `page` cible) et ajoute les filets (`lines`) et
  les `boxes` de chaque page (petits carrés marqués `checkbox`), ce dont a besoin le remplissage d'un formulaire
  sans champs ; `pdf-tables` lit un tableau à bordures à partir de ses
  rectangles de cellules (`source:'ruled'`, cellules multilignes intactes) avant
  la supposition par alignement du texte (`source:'alignment'`) et écrit un CSV par tableau
  quand `output:<dir>` est donné, comme `pdf-images` écrit des fichiers PNG et signale
  où se trouve chaque image sur la page ; l'OCR ajuste
  chaque mot invisible à sa case afin que la couche de texte garde des espaces simples. Les
  aperçus de page (`render`, `qa`, `finalize`) fournissent à pdf.js ses polices standard
  intégrées, de sorte qu'une page composée en Helvetica ou Times ne s'affiche plus
  avec un espacement des lettres. L'adaptateur est scindé en `pdf-writer`, `pdf-forms`,
  `pdf-draw` et `pdf-fonts`, et la compétence est réécrite sous la forme inspecter →
  créer → modifier → sécuriser → vérifier, avec l'exigence de qpdf (PATH ou
  `MIXDOG_QPDF_PATH`), la mise en garde sur les bits de permission, et la limite du
  texte en place énoncées.

- La compétence et le runtime xlsx adoptent la discipline de modélisation qu'un lecteur attend
  d'une feuille de calcul : un audit de formules indépendant du backend (partagé par portable
  `issues` et la revue de qualité) signale une référence de feuille à plusieurs mots sans
  guillemets, un lien vers un classeur externe, un pourcentage stocké comme entier,
  une année sous séparateur de milliers, et un chiffre stocké comme texte
  pour chaque classeur (plus, à titre d'information, une longue feuille dont l'en-tête
  n'est pas figé et une colonne de tableau de nombres au format Standard), et
  sous `auditProfile:'financial-model'` un taux en dur dans une formule, une division
  non protégée, une formule isolée qui rompt le motif de sa ligne ou de sa colonne,
  une référence isolée au-delà de l'étendue peuplée de la feuille (le décalage d'une unité qui
  se recalcule sans erreur), un codage en dur dans une ligne de formules, et des entrées
  indiscernables des
  formules, ainsi qu'une entrée lue par une formule qui ne porte aucune note de source et un
  rapprochement de la feuille Checks qui s'évalue à FALSE — sur les deux backends, puisque
  `issues` d'Excel intègre désormais l'audit partagé aux constats propres de l'hôte. Les instantanés
  exposent le format numérique, la police, la couleur et le remplissage de chaque cellule stylée (les
  entiers BGR d'Excel se normalisent vers la même forme RRGGBB), les notes héritées par cellule et par
  feuille, les tableaux Excel par feuille (les enregistrements d'un tableau sont des données dont le tableau
  constitue la source, de sorte que l'audit ne demande une note que pour les hypothèses extérieures),
  les plages fusionnées et les volets figés dans la forme d'Excel,
  les booléens comme booléens, le `defaultStyle` du classeur, et un
  résumé `document.conventions` (police par défaut, polices utilisées, formats numériques
  par colonne, marqueurs d'entrée, exemples d'entrées) afin qu'une modification puisse suivre les conventions
  propres au fichier ; `set_formula` met entre guillemets les noms de feuilles à plusieurs mots que
  le classeur contient (et, sur les deux backends, tout nom à plusieurs mots écrit
  avant `!` et une référence) et signale la `normalizedFormula`, le recalcul LibreOffice
  renvoie un `status` avec `totalErrors`, un `errorSummary` par
  type d'erreur et cellule, et les `unparsedFormulas` que LibreOffice a réécrites en
  minuscules, et `finalize` refuse un classeur dont le recalcul a trouvé la moindre
  erreur même si la revue a été ignorée. La compétence réécrit ses règles autour de zéro
  erreur de formule, de formules plutôt que résultats collés, de spécifications littérales, d'hypothèses
  documentées, de la légende de saisie et du respect des conventions d'un fichier existant,
  avec `references/model-conventions.md` pour les couleurs, formats numériques,
  la structure, la feuille Checks et la citation des sources.

- La compétence pptx s'ouvre sur une table de routage — une nouvelle présentation est un script
  `author`, une présentation existante passe par `open` → `snapshot` → `batch`, et la lecture est un
  `snapshot` paginé ou l'extracteur de source — et résout ses chemins de scripts
  via `${MIXDOG_SKILL_DIR}`, de sorte que le contrôle qualité des pages, le relecteur indépendant et
  `source-extract.mjs` (déplacé dans la compétence avec un test) s'exécutent depuis n'importe quel
  Projet. La section de modification nomme les pièges que le runtime a réellement :
  une diapositive dupliquée partage sa partie de graphique avec sa source, la décoration du modèle
  reste là où le nombre de lignes de la zone réservée l'a placée, et un script
  qui déclare son propre `pres` hérite du canevas 10 × 5,625 po de pptxgenjs.
  Les compétences docx, xlsx et pdf ajoutent les déclencheurs que les utilisateurs écrivent réellement
  (« Word », « Excel », « PDF 읽어 », « PDF 만들어 »), et la compétence docx indique comment un
  instantané montre un saut de ligne.

- L'édition PowerPoint portable résout la cible de relation d'un graphique comme le fait
  le paquet : pptxgenjs l'écrit comme un nom de partie absolu
  (`/ppt/charts/chart1.xml`), que `set_chart_data` et les autres opérations de graphique
  sur une présentation créée signalaient auparavant comme une partie manquante. Les
  instantanés portables conservent désormais les sauts de ligne et fins de paragraphe sous forme de sauts de ligne — le texte des formes
  et des notes d'une présentation, et le texte des paragraphes, cellules, commentaires,
  révisions, notes et contrôles de contenu d'un document Word — au lieu de coller « 4주차 » et
  « 잔존율 ».

- Les barres d'onglets des volets animent les ajouts et fermetures sur l'horloge de l'interface : un nouvel onglet
  grandit à partir de rien tandis que ses voisins rétrécissent, de sorte que la rangée ne déborde jamais de la
  barre pour y revenir, et un onglet fermé se replie sur place tandis que les
  survivants glissent dans son espace au lieu de sauter. Un brouillon promu en
  session s'échange toujours instantanément, et la barre abandonne son état inutilisé de maintien de largeur.

- La création Office gagne trois structures de qualité de sortie : `author` et
  `batch` renvoient un `audit` mesuré (ajustement, limites, contraste, espacement, paquet)
  avec des comptes par diapositive et une obligation de correction dans le même tour qui compte ses tours ;
  `author` refuse de livrer une présentation dont les chiffres n'ont aucun fait derrière eux
  (`facts_gate`) sauf si le brief déclare `facts: sample`, ce qui transporte une
  mention de chiffres illustratifs à travers qa et finalize ; et la compétence pptx
  livre `scripts/qc-pages.mjs`, un correcteur par page qui exécute une session neuve
  par diapositive avec le seul outil office et n'adopte sa copie de travail que si
  les défauts mesurés de la page n'ont pas augmenté et qu'aucune autre diapositive n'a changé.

- Les compétences scindent leur ligne de liste en une description d'une phrase et un
  déclencheur `when_to_use` ; la liste de compétences du modèle affiche `description — trigger`
  coupé à 250 caractères, l'éditeur de compétences gagne un champ Déclencheur distinct, le
  validateur skill-creator avertit quand une ligne de liste sera coupée, et chaque
  compétence intégrée est réécrite dans la nouvelle forme.

- L'îlot Objectif de la session aligne sa liste de tâches sur l'en-tête replié,
  sépare les lignes par des filets, et se replie au clic extérieur ou sur Échap.

- La surface du téléphone suit l'habillage du bureau : la jauge de contexte se place à côté du
  déclencheur de modèle de la zone de saisie, les marques de la barre d'outils partagent la famille lucide,
  et la feuille de droite s'ouvre comme une seule unité de dock dont l'en-tête porte les mêmes
  bascules de vue que la bande du bureau.

- Les compétences intégrées sont livrées depuis une source de compétences embarquée, et les guides Office
  deviennent des compétences pptx, docx, xlsx et pdf conditionnées par la fonctionnalité qu'elles pilotent.
  Les Réglages regroupent les compétences, serveurs MCP et hooks dépendants sous leur plugin
  ou fonctionnalité intégrée.

- Office crée des présentations PPTX à partir de scripts pptxgenjs avec un guide de conception,
  un kit d'aides, un menu de mises en page et un contrôle qualité visuel mené par le modèle, et tolère les
  différences d'ordre des enfants de présentation et de graphique.

- Les appels d'outils convertissent les arguments en texte JSON vers la forme de leur schéma déclaré,
  y compris les schémas de registre internes.

- Browser Use scinde la politique d'URL, d'onglets, de partitions, de masquage et de scripts d'instantané
  en modules dédiés ; Computer Use affine le modèle d'overlay, le backend de saisie
  et la coordination de session.

- Le préchauffage du démarrage du bureau, la restauration du dock latéral, le calendrier de réinitialisation de l'utilisation, les fichiers de
  découverte appartenant au pont et la récupération du transport de session gardent les démarrages à froid et les
  reconnexions réactifs. Les déploiements FastDirect préchauffent le runtime installé.

- Le lanceur de tests sépare les niveaux rapide, lent et live avec des rapports de durée ;
  les magasins de sessions mettent en cache les résumés de transcription et les balayages de listes ; les utilitaires de
  requêtes de fournisseurs renforcent la gestion du protocole d'Anthropic, Cursor et OpenCode.

## v0.9.160 - 2026-09-02

- La TUI installe désormais son runtime Ink patché depuis une ressource de version versionnée.
  Les compilations de production, bancs de trames et sondes de charge résolvent le paquet
  installé tout en préservant le comportement personnalisé du curseur, de la sélection et du rendu.

- Le démarrage du bureau révèle désormais des coques de volets utilisables avant la fin de l'hydratation, plus lente,
  du catalogue et du runtime. Les surfaces Navigateur, Terminal, Éditeur et dock latéral
  se restaurent indépendamment, avec des sondes de disponibilité ciblées et des services
  hôtes différés qui gardent les démarrages à froid réactifs.

- Browser Use et Computer Use disposent désormais de modules hôtes par rôle au lieu de
  monolithes à plat. Les actions du navigateur partagent un routage explicite, un cycle de vie d'invité et
  des contrats de réponse, avec une gestion renforcée des sélecteurs de fichiers et des boîtes de dialogue, tandis que
  Computer Use sépare les responsabilités de découverte, d'observation, de saisie, de session, d'overlay et
  de backend avec une couverture de sécurité élargie.

- Les modules du runtime Office sont organisés par rôles : cœur, conception, qualité, portable,
  PDF, COM et banc d'essai. La composition libre, la sélection de mise en page pilotée par références,
  les scènes PowerPoint créées et les contrôles d'assurance rendus améliorent
  la qualité visuelle sans affaiblir la sortie modifiable ni les frontières de transaction.

- Les sessions Anthropic OAuth apprennent désormais une version minimale de CLI exigée par le fournisseur,
  ne conservent que les mises à jour vers le haut sûres, et retentent une fois la requête rejetée sans
  remplacer une configuration de version explicite.

## v0.9.159 - 2026-09-01

- La recette de publication Windows vérifie désormais l'inventaire canonique de 16 éléments des réglages
  au lieu de l'ancien décompte antérieur à la navigation.

- Computer Use coordonne désormais les baux de cible au premier plan, recapture après les
  transitions de fenêtre, valide des séquences d'actions bornées et expose un overlay de
  reprise en main par l'utilisateur. Les chemins de capture, de clavier, de ciblage et de récupération sont
  scindés en modules ciblés avec une couverture d'hôte et de pont plus large.

- Browser Use gagne des registres limités à la session et des surfaces persistantes par conversation.
  Les vues de navigateur, de diff et d'utilitaires peuvent rester attachées au dock latéral de chaque
  conversation, tandis que les lectures de fichiers locaux remplacent le chemin dupliqué
  retiré de l'explorateur de dossiers.

- Le compactage à contexte neuf porte désormais une remise de Mémoire bornée, préserve la
  poursuite du tour actif et l'état de l'enveloppe d'outils, et garde stables les dispositions de cache
  du fournisseur au fil du compactage. L'ingestion de la mémoire projette la transcription compactée
  de façon cohérente au lieu de s'appuyer sur le chemin rapide retiré.

- La génération de présentations Office ajoute une direction créative, une grammaire de mise en page, un flux
  visuel sémantique, une revue esthétique du rendu et un score de qualité de publication, de sorte que
  les présentations produites sont plus variées et que les compositions faibles sont détectées plus tôt.

- Les remous de la vérification et de la plomberie de publication chutent nettement : le monolithe de
  3 500 lignes de tool-smoke est désormais composé de quatorze suites `node --test` ciblées sous
  `scripts/tool-contracts/`, avec des assertions fragiles sur la formulation exacte assouplies en
  contrats de phrases clés, la sélection des chemins de CI provient d'une source unique dans
  `scripts/release-paths.mjs` pour la porte de publication comme pour la planification du déploiement,
  et une publication ne réexécute pas la voie critique quand la porte a déjà
  vérifié exactement les mêmes commits.

- Aucune suite ne peut plus pourrir en silence : les derniers monolithes de test
  (provider-toolcall, session-transport, shell-hardening) sont des suites par domaine
  sous `scripts/`, la porte de publication exécute désormais les contrats d'outils
  et de compactage (recall-fasttrack) à chaque push soumis à la porte, et un balayage
  hebdomadaire `suite-health` exécute chaque script `test:*`/`smoke:*` enregistré
  via un catalogue de désactivation qui ouvre un ticket suivi en cas d'échec.

## v0.9.158 - 2026-08-31

- Le hub Extensions offre désormais à Git, Mémoire, Browser Use, Computer Use, Office
  et la voix un parcours cohérent d'installation, de progression, d'activation et de désactivation. Les runtimes
  facultatifs sont préparés à la demande, Office peut installer LibreOffice via le
  gestionnaire de paquets de la plateforme, et la désactivation de la voix préserve les ressources téléchargées.
- L'empaquetage du runtime de bureau est plus petit et plus déterministe : les charges utiles de fonctionnalités
  facultatives restent hors de l'application de base, le code du runtime est préparé une seule fois, les déploiements
  d'instantanés tolèrent les modifications concurrentes, et la CI de publication partage une seule compilation de runtime
  multiplateforme avec des portes explicites pour Git et Computer Use.
- Studio préserve les brouillons par élément et rend l'édition des détails, la sélection et les
  interactions au clavier résistantes à la navigation. L'utilisation du contexte et les contrôles de
  dictée vocale rapportent aussi leur état courant de façon plus cohérente.
- La voie OpenAI OAuth laisse par défaut le préchauffage du prompt WebSocket désactivé,
  évitant une requête de préchauffage inutile sauf activation explicite.
- Terminal-Bench 2.1 publie la comparaison complète `k=5` avec Codex CLI, avec les artefacts Harbor bruts,
  la vérification du commit source, la provenance des coûts récupérés et
  une génération de rapport reproductible.

## v0.9.157 - 2026-08-31

- Browser Use gagne une scission d'hôte plus petite et plus fiable entre onglets, téléchargements,
  interception, permissions, instantanés, rapports de boîtes de dialogue et cycle de vie des pages.
  L'import de profil Chromium inclut désormais le déchiffrement hors ligne des cookies App-Bound v20
  via l'importateur natif empaqueté, sans exposer les secrets déchiffrés au
  moteur de rendu ni à l'agent.
- Computer Use est décomposé en modules bornés de capture, découverte, ciblage,
  observation, saisie et worker. Une propriété des ressources plus équitable, un état
  post-action plus frais, des protections de saisie plus strictes et des scénarios de répétition élargis rendent
  les sessions natives et Chromium de longue durée plus rapides et plus sûres.
- La mémoire passe à un runtime d'embedding E5 compact avec rattrapage incrémentiel
  du plus récent au plus ancien, compression et rétention du cache, classement lexical adapté au coréen et
  récupération des workers inactifs. L'ancien addon natif de jetons et le chemin de modèle hérité,
  plus lourd, sont retirés du runtime livré.
- La récupération de session promeut le journal de points de contrôle en frontière de reprise
  durable, préservant l'utilisation du fournisseur, les ancres de compactage, la remise du rappel et
  la relecture de réflexion d'Anthropic à travers interruption, nouvelle tentative et redémarrage sans
  dupliquer le contexte.
- La création Office ajoute des plans de composition rédigés par le modèle, une bibliothèque de conception
  réutilisable, un aperçu de document, et des primitives Word, Excel et PowerPoint portables plus larges,
  tout en conservant les contrôles d'assurance structurels et rendus.
- Les surfaces web de bureau et mobiles gagnent Browser Use distant, la réception de partage,
  les notifications push, une édition et un aperçu de documents plus riches, une restauration au démarrage plus discrète
  et des mises à jour du cache du service worker plus prévisibles.
- La recherche native borne désormais les baux d'inventaire larges et admet équitablement les travaux
  find, glob et grep concurrents. L'automatisation de publication recompile de façon incrémentielle les ressources
  natives et vocales modifiées, vérifie les sidecars empaquetés et réutilise les artefacts de runtime de plateforme
  inchangés.

## v0.9.156 - 2026-08-29

- La création Office portable gagne le rendu de graphiques et les métriques de texte, de sorte que davantage de
  travaux PPTX et XLSX se terminent sans passer la main à l'hôte COM d'Office.
- Les contrats des outils Browser Use et Computer Use sont révisés en même temps que le
  magasin de réglages du bureau, la validation IPC et le formatage des outils dans la transcription.
- Le défilement virtuel du bureau suit désormais les paquets amont, et l'ancrage en bas
  de la transcription s'appuie sur le report de défilement propre au cœur.
- Les déploiements de développement peuvent s'exécuter depuis un instantané figé de l'arbre de travail
  (`update:dev:snapshot`), ce qui permet à une installation de réussir pendant que d'autres sessions
  continuent à modifier le dépôt au lieu d'échouer à la vérification de l'empreinte des entrées.

## v0.9.155 - 2026-08-29

- L'import de diapositives PPTX, le remplacement d'images et la création de données de tableaux s'exécutent désormais dans le
  moteur portable, de sorte que ces opérations n'exigent plus l'hôte COM d'Office.
- La création Office gagne des modules portables d'empaquetage, de composition, de style de feuille et
  de formes de diapositives derrière le pipeline d'assurance et de qualité existant.
- Le suivi des Objectifs gagne la gestion des rappels et de l'extraction de texte pour les poursuites,
  et le bureau garde les métadonnées de session synchronisées avec un budget de cache du moteur de rendu borné
  pour l'état des sessions non lues.

## v0.9.154 - 2026-08-29

- Les sessions Computer Use sont récupérées sur chaque chemin de sortie au lieu de dépendre d'
  un minuteur unref'd qu'un runtime en partance ne déclenche jamais : l'arrêt du démon et des workers
  les libère, une session qui se ferme libère la sienne, les workers d'hôte inactifs expirent
  sur la même horloge que les revendications de fenêtre qu'ils détiennent, et une connexion client abandonnée
  interrompt la saisie en cours au lieu de la laisser piloter le bureau jusqu'au
  délai de la commande. Le client réessaie aussi une fois auprès d'un pont republié, de sorte que
  le redémarrage de l'application de bureau ne fait plus échouer d'emblée la commande suivante.
- Une page Browser Use plantée se rétablit à la commande suivante au lieu de la faire échouer.
  Les refs liées au document mort sont abandonnées avec lui, de sorte que la récupération ne peut jamais
  renvoyer des coordonnées d'une page qui n'existe plus.
- Le compactage qui s'exécute entre une invite et la requête au fournisseur ne se bloque plus
  quand le runtime de mémoire cale : l'appel mémoire recall-fasttrack est borné pour
  chaque appelant, et pas seulement pour le seul chemin où un délai avait été câblé.
- L'analyseur d'entrées masquées de l'Explorateur Windows découpe la sortie d'attrib.exe avec les règles
  de chemins Windows sur n'importe quel hôte, et la sonde de capacité des hooks de commit fonctionne désormais avec
  les versions de git qui divergent sur la nécessité d'un indicateur pour un nom de hook non natif.
- Deploy cesse de recompiler des runtimes de plateforme identiques à l'octet près. Les sources de test quittent
  à la fois le paquet publié et la clé de cache du runtime, de sorte qu'une modification limitée aux tests
  atteint le cache de runtime préparé au lieu de payer une recompilation Windows de sept minutes. Les suites de bureau
  s'exécutent comme jobs de porte parallèles, dont une voie Windows qui exerce enfin
  Computer Use en CI, et la suite git de 240 secondes ne figure plus dans l'exécution locale par défaut.

## v0.9.153 - 2026-08-28

- Computer Use sous Windows exécute désormais une boucle d'observation plus petite de type CUA : une
  accessibilité compacte et une capture d'écran simple sont renvoyées ensemble par défaut,
  l'état post-action est rafraîchi immédiatement, AX et l'OCR de repli partagent un seul
  budget d'éléments strict, les captures noires, blanches ou incohérentes inutilisables n'émettent jamais
  de repère de coordonnées, les mutations invalident les repères de pixels précédents, une nouvelle
  fenêtre contextuelle du même processus devient la cible de vérification déterministe, les champs de texte
  Electron appartenant à l'application utilisent l'insertion en arrière-plan native du moteur de rendu, la récupération nomme
  un seul échelon d'escalade suivant, et les touches dangereuses de fin de session, les charges utiles shell
  ou les lancements d'hôtes shell/script sont bloqués à la frontière de l'hôte. Un tableau de bord Windows de 23 scénarios couvre désormais les chemins
  natifs, Electron, Chrome, OCR coréen, écran secondaire, état périmé, focus,
  fenêtre contextuelle, sécurité et nettoyage.
- Les observations et tours de Computer Use sont plus rapides sans affaiblir la frontière de saisie :
  des instantanés Win32 légers de transition/trame, la capture exacte de la fenêtre,
  une accessibilité Chromium moderne bornée, une interrogation de lancement adaptative, des protections de ressources de capture
  et une récupération vérifiée du focus/curseur remplacent l'énumération complète répétée des applications
  et les replis non bornés. La saisie littérale ciblée sur un élément peut
  donner le focus et saisir en une seule action, et l'OCR borné peut être inclus dans la capture
  post-action obligatoire. La matrice finale de 23 scénarios × 10 hôtes sources a atteint
  230/230 réussites sémantiques et réduit de
  90,55 %/94,01 % la latence p50/p95 de référence des scénarios ; une matrice de contrainte distincte (dense/minimisé/cible périmée) a réussi
  40/40. Les 30 recaptures post-action redondantes ont été supprimées, et les appels ont baissé de
  36,84 % dans les cinq workflows d'actions regroupables. Le regroupement de mutations arbitraires
  reste non pris en charge.
- Computer Use expose désormais un seul contrat strict de 15 actions au lieu de 28
  actions qui se chevauchaient ou d'un schéma plat à champs facultatifs. Observation/recherche/zoom
  utilisent `capture`, le cycle de vie des fenêtres et du presse-papiers utilise des champs d'opération, et un seul
  objet `capture_after` partagé configure la vérification automatique. Les consignes alignées sur les références
  exigent des cibles exactes fraîches, préfèrent les éléments sémantiques,
  et gardent Browser Use séparé. Le schéma final comptait 2 644 jetons estimés
  avant les extensions de pointe ; le contrat de pointe d'avant le retrait a réussi
  36/36 scénarios de modèle au premier appel. Le contrat de répartition directe actuel
  compte 3 210 jetons estimés et 14 485 octets sur le réseau. `diagnose`, en lecture
  seule, rapporte l'état de préparation de l'OCR/UIA Windows sans pixels d'écran ; `sequence` borné
  s'arrête sur échec ou transition de cible et renvoie un seul état final frais ;
  une cardinalité d'appels stricte empêche les mutations parallèles entre cibles, à la fois
  dans les consignes du modèle et avant la répartition anticipée du runtime. Les appels `computer`
  supplémentaires du même tour ne sont pas exécutés et reçoivent une erreur de récupération avec état frais.
  La sélection en langage naturel a réussi 4/4 chaînes de focus sûres et 4/4 frontières
  de transition. Sur 10 répétitions, une poursuite de deux actions a utilisé 50 % d'appels
  et de captures en moins côté modèle, avec une latence p50/p95 en baisse de 12,34 %/32,31 %.
  Les invites de confirmation de Computer Use et d'approbation de transaction Office côté modèle
  ont été supprimées ; les actions demandées par l'utilisateur s'exécutent désormais directement tandis que
  les motifs de touches, de charges utiles et d'hôtes de script bloqués restent des erreurs fermes.
  L'utilisation mesurée du fournisseur est de 5 150 jetons d'entrée et 4 026 ms p50 par appel
  de modèle. Un schéma post-observation à 12 actions a réduit l'entrée de 18,16 % avec
  27/27 de précision mais a été rejeté parce que des valeurs aberrantes de latence répétées et
  des changements de schéma en cours de boucle briseraient le contrat de cache de préfixe immuable du fournisseur.
  Les actions sémantiques avec des transitions de fenêtre exacte déterministes rapportent désormais
  une vérification confirmée. Aucun repli sur l'ancienne forme d'appel ne subsiste. Après un
  déploiement de développement, la validation de l'application installée a confirmé que le
  `click(ref)` gauche utilise l'activation sémantique et qu'un lancement natif par association de fichier
  renvoie sa cible sélectionnée avec un état frais ; les marques et les coordonnées
  restent des opérations de pointeur explicites.
- Browser Use peut importer les mots de passe, cookies et l'historique de Chromium, ne suggérer que des comptes
  masqués pour l'origine HTTPS courante, et remplir un formulaire de connexion sélectionné
  dans un monde CDP isolé sans exposer le mot de passe stocké au
  moteur de rendu, à l'agent, aux diagnostics ni aux journaux. Utilitaires utilise désormais par défaut le premier
  onglet de droite, migre l'ancien emplacement par défaut sans réinitialiser les dispositions
  personnalisées, et inclut le point d'entrée du navigateur.
- FastDirect calcule désormais l'empreinte, prépare, sauvegarde et restaure atomiquement les
  sidecars natifs d'import du navigateur avec `runtime.asar`, de sorte que les mises à jour
  de développement incrémentielles ne peuvent pas laisser l'application installée sans son importateur.
- L'utilisation du contexte de session enregistre désormais un instantané canonique postérieur au compactage qui
  survit à la persistance et au redémarrage jusqu'à ce que le tour suivant l'invalide. L'état de l'Objectif
  et la récupération du compactage restent cohérents d'un redémarrage de services à l'autre
  au lieu de repeindre une utilisation de jetons périmée ou de perdre un travail reprenable.
- La génération Office partage désormais un modèle de contenu sémantique, des contrôles d'assurance structurels
  et rendus, une revue d'injection de prompt, des portes de liste de contrôle et un pipeline de
  finition pour Word, Excel et PowerPoint. Les contrôles de page/vue des feuilles de calcul, la sélection de la capacité
  des modèles, la persistance native des données de graphiques et la vérification en direct d'enregistrement et de réouverture
  renforcent les documents de qualité de publication.

## v0.9.152 - 2026-08-27

- Le mode Objectif peut désormais porter un objectif de longue durée sur plusieurs tours avec des
  conditions d'achèvement durables, des contrôles de pause et de reprise, des limites de temps, une poursuite
  automatique, des outils de gestion destinés au modèle et un îlot d'état du bureau
  limité à la session.
- Browser Use et Computer Use sous Windows sont disponibles comme fonctionnalités intégrées
  facultatives. Browser Use peut inspecter et manipuler des pages dans l'application ou en arrière-plan,
  tandis que Computer Use combine UI Automation, captures d'écran, clavier, pointeur,
  défilement et actions de fenêtre avec une saisie tenant compte du DPI et des protections de sécurité.
- La récupération du fournisseur préserve désormais l'ordre d'origine du raisonnement, du texte et
  des appels d'outils sur les flux Anthropic, Gemini, OpenAI et compatibles, y compris les
  nouvelles tentatives, tours bloqués, sessions enregistrées, projection distante et compactage.
- Le compactage démarre une nouvelle époque de cache de lecture après avoir modifié la transcription,
  et les sessions existantes synchronisent les outils de runtime nouvellement disponibles aux frontières
  de tour au lieu de garder un catalogue d'outils périmé.
- La navigation du bureau et du mobile est plus claire et plus prévisible : les
  relancements mobiles repartent d'une seule Nouvelle tâche tandis que les reconnexions conservent les volets courants,
  les balayages de volets fonctionnent sur le contenu riche et les superpositions, et les pages latérales, extensions,
  le Markdown, les libellés d'état et les actions de fin de ligne partagent des dispositions réactives plus serrées.

## v0.9.151 - 2026-08-26

- Modifier un lien symbolique modifie désormais le fichier vers lequel il pointe au lieu d'être
  refusé : patch et edit suivent le lien dans tous les moteurs, écrivent
  atomiquement à côté de la vraie cible, et laissent le lien lui-même intact.
- Les exécutions sans interface et de banc d'essai ne laissent plus de bases de données et de processus
  temporaires derrière elles. Chaque exécution reçoit une racine de runtime isolée, l'arrêt attend le démon
  de session au lieu de signaler un succès avant lui, et les clusters orphelins sont
  balayés à la sortie.
- Le compactage de conversation conserve tout ce qu'il doit. Les compactages automatique, manuel et
  effacé partagent un seul chemin, le résumé stocké est en tête avec l'historique brut complet
  derrière lui, et les tours les plus récents survivent verbatim au lieu d'être
  tronqués par un plafond de lignes ou de taille.
- L'exploration lit le fichier d'origine avant de décider comment l'analyser, le compter ou
  le résumer, de sorte qu'une supposition de format ne dicte plus la réponse.
- Finitions du bureau : les images jointes s'ouvrent dans la visionneuse du système, les lignes de quota
  du panneau d'utilisation se lisent dans un ordre naturel, et les panneaux de contexte et de route perdent
  leurs cadres résiduels et leurs contours de focus.
- Les résultats de Terminal-Bench 2.1 sont republiés à partir d'une exécution `k=5` des 89 tâches,
  avec les artefacts bruts de vérification de chaque exécution publiée versionnés
  aux côtés du harnais et des scripts de métriques.

## v0.9.150 - 2026-08-25

- Les résultats d'outils restent faciles à parcourir et honnêtes sur leur taille : la sortie de recherche et
  les lectures multi-fichiers respectent un budget fixe au lieu d'inonder une réponse avec
  des milliers de lignes, et un chemin qui n'existe simplement pas — ou un verdict ordinaire
  sur l'état du dépôt — revient comme la réponse plutôt que comme un échec
  qui envoie l'assistant en récupération.
- Les sessions ne portent plus d'empreinte de fournisseur périmée à travers un redémarrage, et un
  nouveau message réveille immédiatement un tour qui attend une tâche d'arrière-plan, de sorte
  qu'une réponse arrive au lieu de rester derrière l'attente.
- La sélection de texte du terminal se rétablit après un glisser dont le bouton a été relâché
  hors de la fenêtre, et une sélection glissée au-delà du bord haut ou bas
  suit le comportement normal de début et de fin de ligne au lieu de se figer à
  la dernière colonne tenue par le pointeur.
- La dictée vocale demande confirmation avant d'installer son runtime, les cartes d'outils
  et les cadres de diff s'alignent sur le thème partagé, et dix langues d'interface
  sont rafraîchies.

## v0.9.149 - 2026-08-24

- Les sessions OpenAI OAuth parlent désormais par défaut la forme de protocole du client de référence :
  identité stable d'installation et de fil, forme de requête plus légère sur les modèles
  actuels, et gestion conforme au fournisseur d'un socket qui atteint sa limite de durée de vie
  en cours de session.
- Le démarrage de session réserve sa connexion préchauffée au premier tour uniquement
  quand le prompt qu'elle a préchauffé correspond toujours, de sorte qu'un tour dont l'environnement ou la surface
  d'outils a changé démarre à neuf au lieu de renvoyer toute la requête.
- Les listages de répertoires renvoient une première page dimensionnée pour le parcours plutôt qu'un vidage,
  et les recherches de structure de code ne récupèrent les corps complets de symboles que lorsque l'implémentation
  exacte est nécessaire.

## v0.9.148 - 2026-08-24

- Les conversations de bureau et mobiles préservent plus fiablement les brouillons, l'historique, le comportement de suivi,
  les gestes de volets et l'état distant, tout en réduisant les transferts du relais
  et la charge de déploiement du moteur de rendu.
- Les sessions d'agents récupèrent plus cohérentment les flux du fournisseur, le compactage, l'état des workers et les
  résultats d'outils, avec des issues de conflits Git et d'environnement plus claires et une
  télémétrie de recherche plus précise.
- La saisie vocale gagne un chemin de publication de runtime multiplateforme vérifié, tandis que
  la récupération de mémoire, la gestion des processus natifs et la préparation du runtime empaqueté
  sont renforcées.
- L'automatisation de publication, le déploiement FastDirect et les rapports de banc d'essai réutilisent désormais les
  artefacts inchangés et comparent les appels de modèle, le coût et le contexte final avec
  une comptabilité conforme au fournisseur.

## v0.9.147 - 2026-08-21

- Les longues sessions OpenAI conservent désormais intacts leur chaîne de réponses et l'épinglage de l'état du tour
  à travers les reconnexions, les réordonnancements d'éléments et le compactage, de sorte que le cache de préfixe du fournisseur
  survit à une session au lieu de redémarrer en pleine tâche.
- Le démarrage de session préchauffe le préfixe du fournisseur et sépare les détails
  d'environnement du préfixe d'instructions partagé, réduisant les démarrages à froid et le
  téléversement répété d'un contexte identique.
- Les règles d'usage des outils se lisent plus court avec les mêmes garanties : les clauses de routage
  disparaissent désormais avec les outils qu'elles nomment, et les résultats shell sont classés par
  l'exécuteur qui les a produits.
- Les cartes d'outils et résumés de résultats du bureau sont localisés, et la jauge de contexte
  indique l'estimation postérieure au compactage au lieu du préfixe écarté.
- Les exécutions de banc d'essai gagnent des préréglages de routes rapides et un adaptateur de référence CLI grok,
  de sorte que les chiffres de référence proviennent des mêmes conteneurs et du même vérificateur.

## v0.9.146 - 2026-08-21

- Les conversations web mobiles gardent désormais stables le défilement tactile, la mesure du Markdown
  en streaming, les balayages d'onglets, les contrôles compacts de la zone de saisie et les superpositions réactives
  à travers les gestes natifs, la rotation et les dispositions de petit écran.
- Les sessions peuvent transporter une conversation complète vers le modèle actuellement sélectionné
  lorsqu'elle tient dans la limite de contexte de ce modèle, tandis que l'utilisation du contexte et les
  détails de route hérités restent explicites.
- Les groupes d'outils de la transcription préservent leurs appels, arguments, sorties et état
  d'achèvement d'origine pour une inspection détaillée, avec des aperçus d'images localisés et
  une présentation de l'activité plus claire.

## v0.9.145 - 2026-08-21

- Les sessions web mobiles gardent désormais stables l'échelle native de la fenêtre d'affichage, la récupération d'appairage,
  la projection de l'état distant et le défilement de la transcription à travers les gestes tactiles,
  les mesures de lignes en streaming, les restaurations d'application et les connexions lentes.
- Les volets du bureau, les rafraîchissements du contrôle de source, l'activité des outils, les surfaces de commandes et
  l'état des sessions se rétablissent plus cohérentment tout en préservant des dispositions réactives
  et des retours de chargement ou d'interruption plus clairs.
- Le routage des outils d'agent applique désormais des protections d'arguments plus strictes, une politique de mutation Git,
  la gestion du préfixe du fournisseur, la projection des preuves et la récupération de sortie shell
  dans le runtime partagé et la TUI.
- Les outils de publication, de banc d'essai, de localisation et de diagnostic valident désormais leurs
  contrats avec une couverture de non-régression plus large et des rapports de runtime plus compacts.

## v0.9.144 - 2026-08-21

- L'interaction du bureau suit désormais plus fidèlement le focus clavier et pointeur,
  améliore les balayages de volets mobiles et la présentation de la transcription et de l'état, et signale
  l'état des tâches shell d'arrière-plan avec une récupération plus sûre.
- Les volets de diff Git révèlent immédiatement leur propre état de chargement, fusionnent les
  rafraîchissements qui se chevauchent, et affichent le texte du dépôt sans invoquer les commandes
  diff externes ou textconv configurées.
- Solo est désormais le workflow par défaut, les règles d'usage des outils préservent les preuves tout en
  regroupant le travail plus étroitement, et les fenêtres read/grep bornées réduisent le contexte
  inutile sans masquer la pagination.

## v0.9.143 - 2026-08-20

- L'exécution des sessions partage désormais un seul worker de runtime supervisé au lieu d'un
  pool de fragments de processus. Les agents d'arrière-plan restent dans le processus, les attentes du fournisseur cèdent
  leur créneau local d'admission CPU, et les limites de lancement à l'échelle de la machine et la récupération de
  l'état de santé du runtime restent appliquées.
- Les approbations d'appareils distants n'apparaissent que lorsque Réglages → Connexion est ouvert,
  récupèrent les demandes en attente à l'ouverture de ce panneau, et ne se terminent qu'une fois que le
  navigateur a prouvé sa connexion E2EE authentifiée.

## v0.9.142 - 2026-08-20

- L'empaquetage du bureau Linux valide l'architecture cible dans le répertoire de prébuild ABI
  que `node-pty` charge réellement, tandis que les paquets Windows et
  macOS compilés conservent leur chemin de validation `build/Release`.

- Les applications web installées reprennent une approbation de bureau en attente à travers les rechargements, tandis que le
  bureau remplace les invites périmées, les fait expirer avec la requête du relais, et
  n'accepte chaque décision qu'après confirmation du service.
- FastDirect réutilise les cibles de compilation fraîches, un cache persistant du moteur de rendu de production,
  la sortie de runtime préparée et un modèle de coque ASAR extrait. Les déploiements en direct du relais
  calculent indépendamment l'empreinte des changements de moteur de rendu/serveur et ne téléversent
  que les deltas vérifiés du moteur de rendu avant l'échange atomique sur le VPS.
- Le code en ligne suit la police et la taille de la prose environnante, ne laissant que la couleur
  comme distinction en ligne tandis que le code délimité reste en chasse fixe.

## v0.9.141 - 2026-08-20

- La création de tâches du bureau fonctionne sous Electron 41 et Node 24 : le routeur de fragments d'agents
  copie désormais les exports ESM immuables du gestionnaire de sessions dans une façade modifiable avant
  d'installer ses remplacements de session distante.

## v0.9.140 - 2026-08-20

- Les suppressions dans Studio prennent effet dès le premier clic : une exécution terminée libère son
  emplacement de grille dès que son ressource est indexée, de sorte que la suppression de cette ressource ne
  ressuscite plus l'emplacement sous la forme d'une tuile fantôme « generating ». La galerie n'est plus
  plafonnée à 2 000 entrées — une ressource ne quitte le magasin que par une suppression explicite —
  et une exécution qui échoue, démarre sans tâche ou perd son instantané de runtime
  le signale désormais au lieu de tourner en silence.
- Le sélecteur d'onglets mobile se présente comme une grille de cartes et ne gagne un champ de filtre que
  lorsque la liste est assez longue pour en avoir besoin, tandis que l'habillage du téléphone reformule les
  disques de la zone de saisie, l'îlot d'état et les feuilles de panneaux à des proportions tactiles et
  met à portée de main les contrôles qui n'apparaissaient qu'au survol.
- Une application web installée peut s'appairer elle-même : elle ouvre une URL d'entrée routée par appareil,
  demande l'approbation de ce bureau derrière un code à deux chiffres affiché sur les deux
  écrans, et reçoit le matériel d'appairage scellé pour sa propre clé jetable.
  Les navigateurs appairés enregistrent désormais les voies push qu'ils lisent, de sorte qu'un
  téléphone connecté ne paie plus le trafic de terminal, d'éditeur et de fichiers qu'il n'affiche jamais.
- Le serveur de recherche du graphe de code sert les clients à tube partagé avec des files de
  réponses par connexion et des identifiants de requête propres au client, et se termine de lui-même après
  une fenêtre d'inactivité afin qu'un propriétaire tué de force cesse de laisser des serveurs chauds derrière lui.
- Les appels d'outils survivent au bruit des arguments du fournisseur : un chemin de base facultatif omis
  se résout vers le Projet courant au lieu de faire échouer l'appel, les arguments des tâches
  sont restreints à l'action choisie, et la sortie de git conserve sa dernière trame de progression
  et sa ligne fatale finale au lieu d'enfouir la raison sous des trames de redessin.
- Le moteur de rendu charge un seul catalogue de langue d'interface au lieu de onze, fixe la
  langue avant l'évaluation du premier module de l'application, et précharge un fragment de surface à la sélection ; /inherit transporte une conversation existante vers une nouvelle
  session sur la route actuellement sélectionnée.
- Les crédits aux tiers sont portés par LICENSES et NOTICE uniquement.

## v0.9.139 - 2026-08-20

- Antigravity OAuth arrive comme fournisseur : une seule connexion Google expose Gemini 3.x
  et Claude via la passerelle Cloud Code Assist, avec connexion, renouvellement de jeton
  et basculement de point de terminaison suivant la forme existante des fournisseurs OAuth.
- Les agents n'ont désormais que deux états, un modèle épinglé ou désactivé, et Recherche web
  résout le Modèle principal lorsque sa route n'est pas définie.
- Les navigateurs appairés accèdent à la surface d'opérations du bureau — instructions de projet,
  navigation dans les dossiers et emplacements, et contrat git — via un seul module partagé de
  validation des arguments, tandis que l'état de session du relais voyage sous forme de deltas
  compacts propres au client dans des trames E2EE binaires.
- L'application web livre désormais des ressources brotli et gzip précompressées, retient les
  préchauffages d'arrière-plan et les polices sur les liaisons limitées ou lentes, redimensionne les pièces jointes d'images
  et l'audio de dictée avant téléversement, abandonne le flou en direct de l'îlot d'état épinglé
  sur les téléphones, et peint l'accent de la marque en bleu Google.
- La préparation du runtime Windows et l'empaquetage asar survivent aux scripts de cycle de vie du dépôt
  et aux verrous de fichiers transitoires de l'antivirus, et la ligne d'état de la TUI calcule directement
  son nombre de shells en cours sur le chemin instantané.

## v0.9.138 - 2026-08-19

- Les sessions web distantes utilisent désormais des abonnements propres au client, des trames E2EE binaires,
  des deltas compacts d'état/catalogue, le regroupement du terminal et des sondes de latence de rendu,
  réduisant le volume transféré tout en préservant la récupération en direct sur les liaisons lentes.
- Le défilement de la transcription web et la zone de saisie restent visuellement stables pendant
  des instantanés distants concurrents, des changements de session et le rendu mobile.
- Le contexte du runtime, la récupération des requêtes au fournisseur, les notifications de tâches d'arrière-plan
  et la restauration de l'achèvement sont renforcés sur les sessions de longue durée.

## v0.9.137 - 2026-08-19

- La récupération de reconnexion distante rafraîchit désormais les catalogues de sessions et les voies de
  transcription montées, et le contrôle de mise à jour ouvre le groupe de boutons de la barre de titre.

## v0.9.136 - 2026-08-19

- La messagerie Discord/Telegram retirée et la plomberie des sessions de canaux sont supprimées,
  tandis que les barres système mobiles restent systématiquement noires.

## v0.9.135 - 2026-08-18

- Le bureau préserve désormais les dispositions de volets, l'état de la barre latérale, la géométrie des panneaux et
  les brouillons de la zone de saisie à travers les rechargements et les redémarrages FastDirect, avec une couverture de
  non-régression du moteur de rendu élargie.
- L'exécution du shell renforce désormais le nettoyage de l'environnement, la veille à chaud, la récupération de
  l'achèvement en arrière-plan, la gestion des processus natifs et le routage des outils dans les sessions
  interactives et sans interface.
- Les versions Linux de spawn natif sont liées statiquement, la recherche de graphe et les rapports de rappel
  sont renforcés, et le routage de Terminal Bench ainsi que les outils de rapport sont
  mis à jour.

## v0.9.134 - 2026-08-17

- Le bureau livre désormais la marque choisie, un éditeur unifié de routes de modèles avec
  paramètres de modèle et ordre de liste persistant, et déballe node-pty à côté du
  démon empaqueté.
- Le compactage de session est verrouillé par propriétaire : les sessions d'agents restent sémantiques,
  les sessions utilisateur utilisent recall-fasttrack. Les Réglages ne listent plus les Core memories
  (elles vivent sur le projet), et l'inventaire de recette Windows correspond.

- Les intégrations de fournisseurs et d'outils incluent désormais le cycle de vie OAuth et la récupération de jetons
  pour Anthropic, Cursor, Grok et OpenAI, la normalisation des schémas d'outils propre à Grok, et
  un éclatement décomposé des chemins/motifs de search et grep.
- L'orchestration des sessions et les workflows de la TUI appliquent désormais la portée par session propriétaire,
  préservent les cartes de remise terminée et d'achèvement en arrière-plan à travers les restaurations,
  conservent les invites en file d'attente externalisées, et classent les issues entre échecs
  de commandes, erreurs d'outils et absences bénignes.
- La navigation de l'espace de travail du bureau préserve désormais les titres de sessions des volets pendant les
  glisser-déposer, ajoute des nouvelles tentatives de restauration d'espace de travail à froid qui empêchent la perte
  d'onglets, et met à jour les panneaux d'accueil et de configuration des capacités.

## v0.9.133 - 2026-08-16

- La projection de preuves réservée au fournisseur donne désormais des alias aux chemins de fichiers typés répétés
  au sein des époques de mutation, préservant les enveloppes d'outils exactes et les chemins
  reconstructibles tout en réduisant le contexte cumulé dans les longues sessions.
- L'exécution de Git partage désormais une seule politique de mutation entre l'orchestration et
  la projection de preuves, sérialise les écritures à l'échelle du dépôt par rapport aux modifications de fichiers,
  utilise des processus natifs propriétaires de l'arbre, et rend les verrous en file d'attente interruptibles.

## v0.9.132 - 2026-08-16

- L'exécution des outils expose désormais le statut de sortie complet du shell, ajoute une surface
  Git dédiée, renforce la création atomique de patchs et les diagnostics, et améliore
  l'intégrité de la recherche, du listage, du code-graph et du graphe natif sous charge concurrente.
- Le compactage de session, la récupération des fournisseurs/images, le suivi des preuves, la santé des fragments
  et le nettoyage du runtime de Lead préservent désormais l'état en cas d'échec sans masquer
  les workers dégradés ni déclencher de travail de repli inutile.
- Le routage du bureau, l'activité des agents, l'état restauré des volets et le rendu du Markdown
  en streaming restent désormais réactifs et visuellement cohérents entre conversations en direct et
  reprises.

## v0.9.131 - 2026-08-14

- Les portes de publication s'exécutent désormais automatiquement avec une sélection incrémentielle des chemins, les runtimes
  de plateforme du bureau se préparent avant l'empaquetage, les compilations du graphe natif utilisent un
  profil reproductible plus rapide, et le déploiement web/relais de production inclut
  un retour arrière atomique ainsi qu'une vérification des empreintes et de l'état de santé.
- Les voies de publication du bureau empaquettent désormais dès que leur runtime correspondant est prêt,
  les caches du compilateur de graphe restent isolés entre les compilations de reproductibilité, les installations du relais
  sont figées par fichier de verrouillage, et le chronométrage des publications avertit des régressions de 10 %.
- Le nettoyage des agents ne confond plus les projections du pool de Lead avec des workers enfants, de sorte
  que la libération d'un autre runtime ne peut pas fermer la conversation de bureau active ni
  écarter un message de suivi accepté.

## v0.9.130 - 2026-08-14

- La récupération des fournisseurs et des sessions classe désormais les échecs de flux transitoires
  de façon cohérente, retente les tours rejetés pour image sans perdre l'intention de l'utilisateur, et
  préserve l'interruption, le résumé et l'état du résultat terminal à travers les transports
  Gemini et OpenAI.
- Les échecs d'outils sont persistés sans pollution par les traces de test, la politique shell évite les
  faux positifs sur les scripts entre guillemets, et les chemins natifs de recherche/lecture/listage/stat partagent
  un travail annulable tout en préservant l'invalidation fraîche des observateurs et le comportement exact
  de grep/glob sur fichier sous charge.
- Studio, l'utilisation, l'activité des agents, la disposition des volets, la localisation et la présentation des étiquettes
  de workers du bureau restent désormais alignés entre sessions restaurées et en direct.

## v0.9.129 - 2026-08-14

- L'exécution sans interface (exec) lance désormais par défaut une véritable surface solo : les outils de recherche web et de
  mémoire restent désactivés sauf si --web-search / --memory les réactivent, les processus enfants
  du shell héritent d'un proxy sans sortie imposé (la boucle locale reste
  accessible), et la ligne d'environnement de session indique network=offline afin que
  les modèles ne tentent jamais d'accéder au web.

## v0.9.128 - 2026-08-14

- Les outils d'exploration se terminent désormais au tour de recherche : grep consacre son budget de sortie
  à des blocs de source classés (correspondances de branches rares d'abord), find écarte les
  résultats flous composés uniquement de bruit, et les plans de symboles de code_graph filtrent avant
  de plafonner et respectent les demandes de corps.
- Les consignes aux agents regroupent un appel le mieux routé par inconnue au lieu d'un
  éclatement spéculatif multi-outils, réduisant d'un tiers l'usage de jetons du banc d'essai sans
  changement du taux de réussite.
- Renforcement de la récupération de session et de la résilience du runtime pour la recherche native,
  le contrat du shell et les outils read/list.

## v0.9.127 - 2026-08-14

- Les binaires natifs ont désormais un foyer canonique unique dans les GitHub Releases : npm ne livre
  que la CLI, tandis que les exécutions de la CLI vérifient et mettent en cache les ressources à la demande et que les
  versions de bureau embarquent les mêmes ressources de plateforme vérifiées.

## v0.9.126 - 2026-08-14

- La recherche native gère désormais l'intégralité du contrat interne grep/find, préserve
  les erreurs de récupération de regex, et fait chevaucher le préchauffage de la recherche du premier tour et du code-graph.

## v0.9.125 - 2026-08-13

- L'exécution du shell et des tâches d'arrière-plan utilise désormais un seul gestionnaire de processus natif épinglé par hachage
  sur Windows, Linux et macOS, sans repli sur l'environnement, une compilation locale, le
  registre de fichiers, un shell en veille ni un processus Node.
- Les chemins natifs de recherche, patch, téléchargement, médias, rappel, webhook et session
  appliquent désormais des ressources bornées, une propriété plus stricte, et des vérifications renforcées du transport
  et de la chaîne d'approvisionnement des publications.
- L'extraction du runtime de mémoire accepte désormais les liens vérifiés internes à l'archive tout en
  rejetant les traversées, les liens externes et les entrées tar spéciales.
- Le comportement du projet, du terminal, des mises à jour, de l'appairage distant, du relais et des volets du bureau
  inclut désormais les correctifs consolidés de sécurité, de récupération et de disposition réactive.

## v0.9.124 - 2026-08-12

- L'activité des agents du bureau regroupe désormais chaque session active indépendamment de
  l'onglet actif, tandis que les volets de sessions restaurés se préchauffent correctement et que les sessions existantes
  acceptent la saisie de suivi sans attendre l'accusé de réception de l'hôte.
- Le transport des sessions du bureau et du démon survit désormais aux courses au démarrage, aux
  sessions de contrôle périmées, aux pertes transitoires de socket et à la récupération de flux sur place, tout
  en gardant la propriété distante globale lors des changements de focus de session.
- Les préférences de commit Git séparent désormais l'exemple visible des instructions IA,
  sérialisent les enregistrements qui se chevauchent, et valident puis corrigent la sortie Conventional Commit
  avant de l'accepter.
- La mémoire centrale reflète désormais le contexte organisé et généré dans un fichier atomique
  protégé par révision, afin que les sessions puissent charger la mémoire ciblée sans démarrer à froid
  le runtime de mémoire, les mutations rafraîchissant le miroir.
- L'ancrage de la transcription de la TUI et la gestion de la sélection par Échap évitent les sauts visuels et
  la restauration accidentelle de la file, tandis que le repli sur refus de Terminal-Bench suit
  la raison de terminaison du runtime même après une narration en streaming.

## v0.9.123 - 2026-08-12

- La configuration des fournisseurs du bureau récupère désormais les sessions de contrôle périmées sans exposer
  les échecs de transport bruts, et l'historique des invites ne s'engage qu'à partir d'un brouillon vide.
- La recherche de chemins évite les balayages complets à froid de l'arborescence, fusionne les préchauffages d'observateurs, et
  resserre les échéances de la recherche native, la concurrence en masse et les instantanés de processus.
- Les consignes sur le délai d'expiration asynchrone du shell distinguent désormais le travail d'arrière-plan illimité
  des échéances d'arrêt explicites.

## v0.9.122 - 2026-08-11

- Les règles de routage des outils centralisent désormais les conventions de chemins, suppriment les consignes
  de regroupement en double, et n'exigent une inspection en lecture seule que lorsque les preuves sont menacées.
- La vérification préalable du banc d'essai Anthropic résout désormais correctement les imports de fournisseurs depuis
  des instantanés temporaires isolés du harnais.

## v0.9.121 - 2026-08-11

- Les règles d'exécution des outils et les diagnostics du shell distinguent désormais les absences
  de chemin concluantes, font confiance aux enveloppes vérifiées, conservent les vérifications de valeur dans le même tour, et font ressortir
  les faits de commande introuvable issus de stderr.
- La virtualisation de la transcription du bureau épingle désormais les extrémités de la sélection de texte native
  pendant le défilement automatique lors d'un glisser, tandis que les lanceurs d'utilitaires alignent leur icône et leur texte
  dans des lignes dimensionnées selon le contenu.

## v0.9.120 - 2026-08-11

- Les tâches shell d'arrière-plan conservent désormais leur session propriétaire et leur démon après que chaque
  vue s'est détachée, de sorte que l'éviction pour inactivité ne peut pas annuler la tâche avant la livraison
  de son achèvement.

## v0.9.119 - 2026-08-11

- Les compilations de reproductibilité de Native Graph et Token s'exécutent désormais sur des runners
  indépendants en parallèle, tandis que les téléversements DMG et ZIP pour macOS Intel se chevauchent et abandonnent
  rapidement les transferts bloqués.
- La navigation des projets du bureau, les surfaces d'utilitaires, le focus de la transcription et le comportement de la
  virtualisation intégrée sont affinés, avec des styles d'exécution d'outils plus serrés
  et une réutilisation des processus du système de fichiers.
- La gestion des pièces jointes Discord et Telegram préserve la livraison de médias bornée
  et valide directement le comportement des téléversements Telegram.

## v0.9.118 - 2026-08-11

- Le bureau regroupe Agents, Recherche et Contrôle de source dans le dock d'utilitaires,
  garde Utilitaires sélectionné pendant le lancement des outils, et aligne le traitement des avertissements et
  des échecs entre cartes d'outils restaurées et en direct.
- Le listage de fichiers et la recherche native fusionnent désormais les énumérations concurrentes, prennent en charge
  des requêtes persistantes annulables et des instantanés de processus, et préservent le comportement de
  repli borné sous une forte dispersion du système de fichiers.
- Le regroupement du code-graph, la réutilisation de la veille PowerShell, le suivi de l'arbre de processus du shell
  et l'invalidation des caches sont renforcés contre le travail concurrent et l'état périmé.

## v0.9.117 - 2026-08-11

- L'envoi d'invites du bureau prend désormais en charge la mise en file immédiate par Entrée et la restauration précise
  par Échap du texte et des pièces jointes en attente, tandis que le défilement de la transcription
  diffère les corrections du virtualiseur pendant le mouvement actif du lecteur.
- Utilitaires du bureau présente désormais des lanceurs directs Studio, Terminal et Explorateur
  avec des descriptions localisées, tandis que la barre d'activité utilise l'identité créative
  Utilitaires et une présentation de l'utilisation rafraîchie.
- Les actions de canaux obsolètes destinées au modèle et leur plomberie de répartition par fournisseur
  sont supprimées afin que le catalogue d'outils annoncé corresponde à la surface du runtime.
- Les consignes d'exécution des outils resserrent les preuves regroupées et la vérification dans le même tour,
  tandis que les salves concurrentes de système de fichiers, de graphe, de patch et de shell gagnent une gestion bornée
  des pools de threads, des voies de lancement et de la pression d'accessibilité.

## v0.9.116 - 2026-08-11

- L'analyse des tours H5 de Terminal-Bench ajoute des traces de tâches récompensées et des décomptes
  agrégés de tours pour la comparaison finale à effort élevé.

## v0.9.115 - 2026-08-11

- L'analyse des tours H4 de Terminal-Bench enregistre les sondes de tâches réussies à effort élevé
  et leur cadence de récupération, de patch et de vérification.
- Les consignes d'exécution des outils traitent désormais les faits de tâche et les vérifications prouvées comme un état connu
  durable et gardent la vérification du patch dans le même tour d'exécution.

## v0.9.114 - 2026-08-11

- Les identités d'outils devinées sont désormais vérifiées avant les appels dépendants, avec une analyse
  des tours H3 de Terminal-Bench enregistrant les motifs de récupération qui en résultent.

## v0.9.113 - 2026-08-11

- Les consignes sur les outils regroupent désormais des échantillons de preuves distincts et évitent les activations
  redondantes d'outils différés ou de projets, avec l'analyse des tours de Terminal-Bench
  capturant les motifs de sondes sérielles restants.

## v0.9.112 - 2026-08-11

- Les surfaces d'utilitaires, d'activité, de transcription, de réglages et de dépôt du bureau sont
  simplifiées autour d'une configuration ciblée des fonctionnalités et de régressions compactes.
- La récupération des fournisseurs, les diagnostics shell/listage et la vérification de publication sont
  consolidés en suites plus petites critiques pour la livraison sans affaiblir leurs contrats de
  transport, de ressources ou d'empaquetage.

## v0.9.111 - 2026-08-11

- La navigation dans le dépôt utilise désormais la surface directe des outils intégrés sans
  agent explorateur distinct, réduisant la charge de routage et la configuration héritée.
- Les décisions de nouvelle tentative WebSocket d'OpenAI préservent les erreurs actuelles d'authentification, de limitation de débit et
  d'annulation, tandis que la récupération du transport de session et la déduplication
  des achèvements sont renforcées.
- Le regroupement des outils, l'éclatement du graphe, les rapports de progression et le comportement de la transcription, des
  réglages et du dock d'utilitaires du bureau sont rationalisés avec des régressions ciblées.
- Les profils de Terminal-Bench 2.1, les exécutions reprenables, les instantanés immuables du harnais et
  la comptabilité des coûts sont resserrés pour des comparaisons natives reproductibles.

## v0.9.110 - 2026-08-11

- Les transports des fournisseurs bornent désormais les blocages non-streaming d'Anthropic, distinguent
  les échecs de transport réessayables des refus du modèle, préservent la continuité du raisonnement OpenAI
  lors de la récupération, et préchauffent les sessions WebSocket compatibles.
- Les outils patch, list et shell récupèrent en un appel les décalages uniques de chemin ou de contexte
  tout en conservant les protections contre l'ambiguïté, les liens symboliques et les commandes destructrices.
- La complétion des titres de session et la gestion du repli sur la source Markdown sont plus
  résilientes, avec des régressions ciblées sur le fournisseur, le moteur de rendu, les outils et le routage.
- Les diagnostics de Terminal-Bench 2.1, les références natives équitables, la comptabilité de l'utilisation et
  les expériences reproductibles de relecture du raisonnement sont étendus.

## v0.9.109 - 2026-08-10

- Les commandes shell qui se terminent avec un code non nul sont traitées comme des résultats de commande
  plutôt que comme des échecs d'outil, avec un statut cohérent dans le runtime et la TUI.
- Le routage des outils, les limites de l'explorateur, les contrats de styles de sortie et leurs suites de
  régression sont resserrés pour éviter le travail redondant tout en préservant des rapports concis
  destinés à l'utilisateur.
- Les racines de patch compactes établissent désormais à la fois la frontière d'écriture et le
  repère des chemins relatifs, avec des consignes de récupération plus claires.

## v0.9.108 - 2026-08-10

- L'analyse des patchs compacts accepte les enveloppes héritées Begin/End autour des sections
  compactes tout en laissant l'entrée V4A canonique inchangée.

## v0.9.107 - 2026-08-10

- Les sessions d'automatisation non interactives et de banc d'essai utilisent explicitement un contexte
  d'approbation implicite, tandis que les workflows interactifs conservent leur porte d'approbation utilisateur.

## v0.9.106 - 2026-08-10

- Les clients MCP, la découverte des outils, les instructions, l'exécution, le rafraîchissement différé et
  le démontage sont isolés par portée de runtime, de sorte que des serveurs de même nom ne peuvent pas fuir
  entre des sessions concurrentes ou des agents autonomes.

## v0.9.105 - 2026-08-10

- L'accès distant se fait uniquement par application web : le paquet Capacitor/Android retiré,
  les routes de téléchargement APK, les hooks de coque native et le câblage des versions de publication mobile
  sont supprimés, tandis que le déploiement du relais gagne une étape explicite de préparation du moteur de rendu.
- Les appels d'outils normalisent désormais les entrées du projet courant en chemins relatifs compacts,
  rejettent de façon cohérente les portées incohérentes ou redondantes, et préservent la parité
  entre les contrats des outils shell, patch, graph, explore et intégrés.
- Le rapport de contexte sépare l'utilisation visible du fournisseur de la pression de compactage
  et de la réserve configurée, tandis que la réflexion adaptative d'Anthropic laisse son mode d'affichage
  à l'API sauf remplacement explicite par un opérateur.
- Les brouillons de nouvelle tâche gardent leur propre onglet de projet lors de la sélection ou de l'enregistrement d'un
  projet, et les changements Fast de session réussis amorcent le prochain brouillon correspondant
  sans remplacer un choix de modèle différent.

## v0.9.104 - 2026-08-09

- Le routage des outils localise désormais une seule fois les coordonnées inconnues du dépôt, assigne chaque
  facette de preuve à un seul outil dédié, ne regroupe que les appels indépendants, et
  garde les modifications de texte et la vérification derrière la barrière d'exécution des patchs.
- L'inspection des répertoires expose les fichiers cachés et les métadonnées de fichiers sans exploration par
  Shell, tandis que les workflows sans délégation omettent le brief de Lead inutilisé et
  utilisent une surface d'outils plus petite et alignée sur les capacités.

## v0.9.103 - 2026-08-08

- La navigation du bureau, la zone de saisie, Studio, les réglages et les surfaces de transcription partagent désormais
  une disposition réactive plus serrée, avec un suivi du défilement virtuel renforcé, la
  gestion des fichiers locaux et une couverture de régression DOM élargie.
- Le moteur de rendu distant est livré comme application web installable avec un manifeste stable, une
  icône et un service worker réseau seul, tandis que le relais sert ces ressources
  avec les types de contenu requis pour le manifeste et le service worker.
- L'exécution Solo ne porte plus les définitions d'agents obsolètes de débogueur, de tâche de planificateur ou
  de gestionnaire de webhook et supprime leur protocole de routage/cache périmé, gardant les services
  intégrés séparés des agents personnalisés modifiables.
- La génération d'images Codex hébergée sélectionne explicitement l'outil d'image pour les modèles
  pris en charge, avec une couverture ciblée du corps de requête.

## v0.9.102 - 2026-08-08

- Incrément de version de maintenance ; aucun changement fonctionnel par rapport à la v0.9.101.

## v0.9.101 - 2026-08-08

- Échap rappelle désormais dans la zone de saisie les messages en file d'attente et non encore traités
  avant toute autre chose — dans l'ordre de la file — de sorte qu'un Échap en plein tour modifie le
  suivi en attente au lieu d'interrompre le tour ; une seconde pression annule toujours.
- Les workflows sont de pures définitions de style de travail : les packs ne portent plus de liste
  d'agents. Chaque agent défini (intégré et personnalisé) est disponible pour tout workflow
  délégant, Solo reste sans délégation via `delegation: none`, et la
  suppression d'un agent personnalisé le retire de toutes les surfaces à la fois, y compris
  du lancement par nom.
- Réglages → Général a gagné des interrupteurs indépendants Recherche web, Explorateur et Mémoire ;
  Mémoire conditionne désormais les outils de mémoire/rappel ainsi que l'injection de mémoire
  centrale, tandis que les cycles de mémoire d'arrière-plan sont passés dans Contexte comme leur propre
  interrupteur.
- Les exécutions de rôle sans interface et les sessions de banc d'essai démarrent avec explorateur, recherche web et
  mémoire désactivés (surface classique) et les réactivent par exécution via des indicateurs ou des
  variables MIXDOG_FEATURE_*.
- La politique d'outils partagée supprime le tour obligatoire de vérification après modification,
  retient la preuve suffisante la moins coûteuse par recherche, et définit explore comme une recherche
  de source simple sur les arbres et fichiers sources avec une cible concrète par
  requête.

## v0.9.100 - 2026-08-07

- Le style de la commande de contexte ne dépend plus de l'ouverture préalable des Réglages et n'entre
  plus en collision avec la classe de contexte globale de Monaco, et le rattachement de la transcription
  n'annule plus un petit mouvement de molette du lecteur.
- Les empaqueteurs du bureau restaurent désormais les téléchargements npm avec une clé de cache limitée aux dépendances,
  de sorte que les estampilles de version de publication ne démarrent pas à froid chaque installation de plateforme.
- Les brouillons masqués sont traités comme un travail reprenable plutôt que comme des publications livrées,
  empêchant les publications échouées de consommer un numéro de correctif supplémentaire.

## v0.9.99 - 2026-08-07

- La typographie de la transcription du bureau sépare désormais le contenu, l'état opérationnel et
  les métadonnées en une hiérarchie plus stable, tandis que Fast utilise une icône compacte à états.
- La récupération de l'explorateur éclate désormais chaque facette de localisation concrète une seule fois, préserve
  mot pour mot les chemins renvoyés, et arrête la récupération bornée au lieu de renvoyer une
  ancre faible ou reconstruite.
- Les lectures synchrones du catalogue de modèles ne lancent plus de requête réseau globale implicite.
  Le préchauffage de session reste le seul propriétaire des E/S du catalogue distant, de sorte que
  les transports injectés par le fournisseur restent hermétiques sur une installation à froid.
- La voie de publication isolée prépare désormais explicitement un runtime natif de code-graph vérifié
  au lieu de dépendre d'un binaire ambiant laissé par un job précédent.
- Les ressources de publication macOS Intel utilisent des téléversements HTTP/1.1 bornés, fichier par fichier, avec
  vérifications d'achèvement distantes et nouvelles tentatives, empêchant qu'un transfert CLI bloqué
  retienne indéfiniment toute la publication.
- La reprise d'une publication non publiée de même version intègre désormais ses notes accumulées
  dans cette version avant de publier, au lieu de laisser un travail livré marqué
  comme Unreleased.

## v0.9.98 - 2026-08-07

- L'appairage du navigateur distant établit désormais un canal chiffré de bout en bout authentifié
  avant que tout état de session, donnée de terminal ou charge utile RPC puisse traverser le
  relais ; les voies média non chiffrées restent fermées.
- Les pièces jointes du bureau préservent l'identité et les métadonnées des fichiers à travers la frontière de
  session, avec une extraction bornée d'images/PDF et une normalisation des médias partagée
  pour les entrées des fournisseurs.
- L'accueil du bureau et les textes de réglages associés sont localisés dans toutes les langues
  livrées, tandis que la composition IME, le suivi de la transcription virtuelle et les contrôles du
  mode fast se comportent de façon cohérente dans les volets de longue durée.
- La récupération de session, la livraison des messages en attente, la mise en cache du catalogue des fournisseurs, la
  génération de titres, les instantanés de worktree et les métriques de runtime bornées sont resserrés
  autour du service de session unifié.
- La validation de publication est scindée en voies parallèles, la compilation du bureau chevauche
  les portes, les runtimes préparés sont mis en cache, et les paquets de plateforme sont téléversés vers un seul
  brouillon masqué avant la publication atomique. Les dépendances réservées au moteur de rendu ne sont plus
  dupliquées dans l'archive du bureau, ce qui réduit l'installateur Windows d'environ un tiers.

## v0.9.97 - 2026-08-07

- Le protocole de session 1 porte désormais un index de compatibilité explicite, permettant aux
  clients plus récents de rejeter des démons plus anciens tandis que les clients plus anciens peuvent s'attacher via la
  surface de compatibilité prise en charge sans piles moteur/backend parallèles.
- Les flux du bureau, du terminal, des canaux, d'OAuth et de la mémoire partagent désormais le démon de session
  unifié à l'échelle de la machine ; les transports moteur/backend obsolètes, les replis
  et les cales de compatibilité ont été retirés de la ligne de développement.
- La propriété des sessions et les portes de charge des outils coordonnent désormais le travail parallèle de shell,
  patch, read, code-graph, mémoire et canaux avec une admission équitable,
  moins d'E/S dupliquées et une couverture d'annulation/récupération renforcée.
- Le focus multi-volets du bureau, le glissement des onglets, l'état de revue, les notifications, le nommage des
  fournisseurs, les diagnostics de mise à jour et l'empaquetage des mises à jour de développement ont été
  resserrés, avec des tests de régression du moteur de rendu et du transport de session élargis.
- Les commandes de reproduction de Terminal-Bench et la validation des coûts pointent désormais vers
  l'exécution archivée exacte et échouent clairement lorsqu'un ensemble d'essais demandé est absent.

## v0.9.96 - 2026-08-07

- La discipline de publication exige désormais que chaque paquet d'application soit pré-incrémenté lorsque
  le protocole réseau du moteur change, garde les versions de l'espace de travail synchronisées, et
  publie cette identité en attente sans second incrément accidentel.
- Les surfaces de développement et installées continuent à partager le magasin existant de données et
  d'authentification ; la discipline de protocole/version empêche le décalage de démon de même version
  sans cacher les identifiants derrière un nouveau profil.
- La validation de publication conditionne désormais l'empaquetage des plateformes et supprime une exécution
  dupliquée du code-graph, évitant cinq coûteux jobs de paquets quand une porte ciblée échoue.
- Les conflits de protocole du bureau expliquent désormais le chemin de récupération par mise à jour/fermeture et
  réouverture au lieu de faire apparaître une exception brute du transport de session.
- Le démon unifié de protocole 1 supprime l'hôte de session de bureau en double,
  rétablit le comportement de reconnexion/resynchronisation du démon, et préserve le travail d'outils terminé
  à travers les frontières de délai d'expiration et d'annulation.

## v0.9.95 - 2026-08-06

- Un processus global à la machine possède chaque session en direct, et la TUI du terminal ainsi que
  chaque fenêtre de bureau s'attachent comme des vues via un transport HTTP+SSE 127.0.0.1, de sorte qu'il
  n'y a aucun rôle propriétaire/observateur à négocier entre les surfaces.
- Les invites soumises ne peuvent plus être perdues entre surfaces. La soumission d'une vue du démon
  conserve sa réponse synchrone mais est retentée jusqu'à ce que le moteur la prenne
  (et redélivrée après un redémarrage du démon), une soumission en partage direct est
  accusée par le propriétaire et se rabat sur la file durable lorsqu'elle est
  refusée ou sans accusé, et la file écarte un identifiant de soumission redélivré
  au lieu de publier deux fois le message.
- Édition inter-clients : reprendre une session qu'une autre vue détient déjà adopte
  ce moteur en direct au lieu d'en charger une seconde copie, les trames du moteur se diffusent à
  chaque vue, et un moteur ne se termine qu'avec sa DERNIÈRE vue — de sorte qu'un terminal et
  une fenêtre de bureau peuvent piloter une même session tour par tour.

## v0.9.94 - 2026-08-05

- La bande d'onglets du bureau rétrécit les onglets ensemble vers les planchers actif/inactif
  avec chaque onglet visible au lieu de défiler, et les coques tactiles se replient en une
  liste de bascule titre + compteur.
- Le Markdown en streaming répare la queue en direct (`**`, `` ` ``, `~~` non fermés) et
  limite le verrou de géométrie du code délimité à son propre fragment, de sorte que les titres, listes
  et le gras sont mis en forme pendant que le modèle tape encore.
- La revue de tour est déplacée dans la chronologie défilante (les diffs de tour voyagent avec
  le fil), mettant fin au décalage de la pile de la zone de saisie à l'entrée d'une session ; les notices
  de ton avertissement utilisent désormais la paire d'états ambre au lieu de la paire neutre.
- La bande de légende native est transparente afin que la barre de titre DOM et les voiles des boîtes de dialogue
  l'assombrissent directement ; la paire ◀ ▶ de cycle de volets est retirée (Alt+Gauche/Droite conserve
  le cycle de focus) et les boîtes de dialogue de projet détiennent la revendication d'assombrissement de la barre de titre.
- La capture de l'interface du bureau pilote Nouvelle tâche et Réglages via Ctrl+N / Ctrl+,,
  épingle la langue de capture, et vérifie la disposition étroite de 360 px des réglages.
- Affinements de la fenêtre de transcription de la TUI et du harnais de gigue, ainsi que sondes
  de course de sélection de session du bureau.

## v0.9.93 - 2026-08-04

- Audit des dépendances ramené à zéro dans le cœur et le bureau : `npm audit fix` pour
  fast-uri, ip-address, hono/@hono/node-server, undici racine et
  brace-expansion ; le remplacement d'undici imbriqué de discord.js passe à 6.28.0 ;
  le remplacement `dompurify` du bureau `^3.4.12` élimine le lot de XSS de Monaco.
- Audit des fonctionnalités du README : section de l'atelier de bureau, détail du sous-système de mémoire,
  appairage QR du relais, cron en heures calmes et transcription Whisper locale,
  sessions de volets parallèles, assistant d'accueil.
- Discord : suppression de la dernière commande slash enregistrée (`/stop`) ; le démarrage
  efface toujours les ensembles de commandes globaux/de serveur périmés.
- Terminal-Bench 2.1 : résultats corrigés, graphiques de comparaison de remplacement et
  scripts de reproduction/vérification.
- CI : Deploy est désormais le point d'entrée unique de publication (chaîne d'approvisionnement des jetons
  intégrée, portes dérobées de push de tag supprimées) avec une porte de journal des modifications de publication.
- Versions de paquets unifiées à 0.9.92 (mobile/relais alignés) et historique du dépôt
  écrasé jusqu'à une racine propre.

## v0.9.92 - 2026-08-02

- Version de référence : paquet npm, installateurs de bureau et ressources natives de la chaîne
  d'approvisionnement (runtime, patch, graph, token, runtime vocal).
